use crate::atomic_value::AtomicF32;
use crate::audio_backend::{
    AudioBackend, AudioStream, DuplexBlock, FrameClock, FrameTiming, InputDelivery, Process,
    StreamCallbacks, StreamEvents, StreamFormat, StreamRequest,
};
use crate::lock::{AudioMutex, LockIgnorePoison, RwLockIgnorePoison};
use crate::published::Published;
use crate::take_timing::{TransportStampCell, TransportStamps};
use crate::time_signature::TimeSignature;
use std::path::Path;
use std::sync::atomic::{
    AtomicBool, AtomicI64, AtomicU16, AtomicU32, AtomicU64, AtomicU8, Ordering,
};
use std::sync::{Arc, Mutex, RwLock};

use crate::effects::EffectChain;
use crate::instrument::Instrument;
use crate::note_log::{self, RecordingSink};

mod clip_player;
pub(crate) mod cost_log;
mod dropouts;
mod frozen;
mod metronome;
mod parallel;
pub(crate) use parallel::{graph_cap, graph_need};
mod preview;
mod render;
mod schedule;
pub(crate) mod stereo_delay;
#[cfg(test)]
pub(crate) mod test_signal;
mod track_graph;
mod track_handle;
mod track_render;
mod wrap_split;

pub use clip_player::{same_buffer, ClipSchedule, ScheduledClip, Swap};
use clip_player::{BlockTiming, PlayerState};
pub use dropouts::*;
pub use frozen::FrozenAudio;
use metronome::*;
pub use preview::*;
pub use render::*;
pub use schedule::*;
use track_graph::StagedRoutes;
pub use track_graph::{GraphRoutes, TrackGraph};
pub use track_handle::*;
#[allow(unused_imports)]
pub use track_render::*;

/// Default/minimum loop length in bars; a song with nothing placed past
/// here still loops over a sensible span (see `set_song_end_beats`).
pub const TIMELINE_BARS: u32 = 8;

/// `TIMELINE_BARS` true bars of `meter`, in engine beats (quarters).
pub fn total_beats(meter: TimeSignature) -> f32 {
    TIMELINE_BARS as f32 * meter.bar_beats()
}

/// Every rate the Settings dialog can offer (filtered to the device's
/// `sample_rate_range`), high to low.
pub const KNOWN_SAMPLE_RATES: [u32; 6] = [192_000, 176_400, 96_000, 88_200, 48_000, 44_100];

/// Default master-clip oversampling per output rate: a lower rate needs
/// more oversampling for the same headroom above Nyquist.
///
/// | Sample Rate | Default oversampling |
/// |---|---|
/// | 192 kHz, 176.4 kHz, 96 kHz | 1x |
/// | 88.2 kHz | 2x |
/// | 48 kHz, 44.1 kHz, anything else | 4x |
pub fn default_oversampling_factor(sample_rate: u32) -> u32 {
    match sample_rate {
        192_000 | 176_400 | 96_000 => 1,
        88_200 => 2,
        _ => 4,
    }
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

/// `pending_seek`'s "no seek pending": a NaN bit pattern, never a posted
/// beat position.
const NO_SEEK: u64 = u64::MAX;

pub struct AudioEngine {
    /// The platform audio API (`audio_backend`) every stream opens on.
    backend: Box<dyn AudioBackend>,
    /// `None` only while `set_sample_rate` re-activates the plugins, or
    /// after a failed rebuild.
    stream: Option<Box<dyn AudioStream>>,
    pub sample_rate: u32,
    /// The device's advertised rate range, refreshed on every stream
    /// rebuild — the Settings dialog only offers rates inside it.
    sample_rate_min: u32,
    sample_rate_max: u32,
    /// The requested buffer size (`None` = device default); see
    /// `observed_buffer_frames` for what a stream actually runs at.
    pub buffer_size_frames: Option<u32>,
    /// Everything the GUI and the callback share, kept across stream
    /// rebuilds.
    shared: Arc<EngineShared>,
    /// Master insert chain, run once on the summed mix: the same `Arc` as
    /// `shared.master_effects`, public for the GUI.
    pub master_effects: Arc<EffectChain>,
    /// The render in progress (`render.rs`); after `stream`, so a drop
    /// joins the render thread before removing its files.
    active_render: Option<render::ActiveRender>,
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
    /// The song's end in beats (its content rounded up to a bar), pushed
    /// by the GUI every frame: where playback wraps when the playhead is
    /// at or past the loop range's end (see `schedule::wrap_plan`).
    song_end_beats: AtomicF32,
    /// The loop range the GUI pushes every frame, `(0, song_end)` without
    /// one: playback wraps to its start.
    loop_range: AtomicLoopRange,
    /// Clip play's tail: at the point the loop would wrap, stop with the
    /// playhead parked on the loop end instead (`begin_block`).
    stop_at_loop_end: AtomicBool,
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
    /// Every track and the connections between them, as one value (see
    /// `track_graph`).
    tracks: Published<TrackGraph>,
    /// Master insert chain, run once on the summed mix.
    master_effects: Arc<EffectChain>,
    /// Track-bound automation, evaluated once per block against the
    /// playhead.
    automation_tracks: Published<Vec<crate::automation::PlacedAutomationTrack>>,
    /// Clip-bound automation lanes, emitted as MIDI CC/pitch bend to the
    /// named track's instrument (see `PlacedMidiAutomation`).
    midi_automation: Published<Vec<crate::automation::PlacedMidiAutomation>>,
    /// A pending Stop/seek position in beats (`f64` bits, `NO_SEEK` for
    /// none), converted and applied by the callback itself, at that
    /// block's tempo, so `playhead_samples` has exactly one writer.
    pending_seek: AtomicU64,
    /// The engine's monotonic block/frame clock, advanced once per
    /// backend callback and kept across stream rebuilds. Its block count
    /// is the callback's heartbeat: the GUI watchdog rebuilds the stream
    /// if it stops moving (an unrecovered ALSA underrun, observed live).
    frame_clock: Arc<FrameClock>,
    /// When the output's frames are heard on the wall clock, observed once
    /// per backend block (see `FrameTiming`); takes map it onto each
    /// capture device's frames (`take_timing`).
    output_timing: FrameTiming,
    /// The song position each block renders and where playback last
    /// started and stopped, in output frames, for frame-exact take starts
    /// and stops (`take_timing`). Written by the callback only.
    transport_stamps: TransportStampCell,
    /// `transport_stamps`' play-start count when the GUI last started the
    /// transport: the start a take armed with it waits for.
    play_request_base: AtomicU64,
    /// An audio take is running (written by the GUI's `update_recording`,
    /// read once per block into the plugins' transport as `IS_RECORDING`).
    /// The transport never wraps while it is set: it plays on past the loop
    /// range and the song end until Stop.
    audio_take: AtomicBool,
    /// A MIDI take is running. It wraps only at a loop range it started
    /// inside (`schedule::no_wrap`).
    midi_take: AtomicBool,
    /// Live events a recordable device produced, as delivered to a track
    /// (`live_events::CapturedEvent`): the audio thread pushes, the GUI drains.
    captured: Arc<crate::live_events::CaptureQueue>,
    dropouts: DropoutCounters,
    /// Bumped by `stop` (and `reset_all_and_wait`) to ask for every
    /// instrument to be reset; the callback resets each track whose
    /// `TrackHandle::reset_applied` is behind, at its next block, on the
    /// audio thread (`apply_reset`).
    reset_generation: AtomicU64,
    /// Bumped by `panic` (the top bar's Stop): every track's instrument
    /// is reset and sent All Sound Off and All Notes Off, and every effect
    /// chain, Master's included, reset, at the next block
    /// (`TrackHandle::panic_applied`, `EffectChain::apply_panic`).
    panic_generation: AtomicU64,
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
    /// Bars in the running count-in (`start_count_in`).
    count_in_bars: AtomicU32,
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
    /// Off for playback; see `render.rs`.
    render: RenderMode,
    /// How late the latest path into Master is, in samples, as the last
    /// block's delay compensation worked it out: with the master chain's
    /// latency, what a render trims off its start.
    master_path_latency: AtomicU32,
    /// The most pool workers the mixer may render tracks on, recomputed by
    /// the GUI once a frame (`parallel::graph_cap`); 0 renders serially.
    graph_cap: AtomicU32,
    /// The most workers a block used since the GUI last took it
    /// (`take_graph_workers_peak`), like `cpu_load`: a one-block spike
    /// between two GUI frames still shows.
    graph_workers_peak: AtomicU32,
    /// The GUI's latest `platform::pressure` reading as f32 bits, `NO_PRESSURE`
    /// once the callback took it (`take_cpu_pressure`).
    cpu_pressure: AtomicU32,
    /// The cause log (`cost_log.rs`), present only when `SLIMPHONIC_COST_LOG`
    /// asked for it at start.
    cost_log: Option<Arc<cost_log::CostLog>>,
    #[cfg(test)]
    graph_hooks: parallel::GraphHooks,
}

/// `EngineShared::cpu_pressure` with no reading waiting: a NaN's bits.
const NO_PRESSURE: u32 = 0x7fc0_0000;

impl EngineShared {
    /// Callback: the CPU pressure reading the GUI left since the last call.
    fn take_cpu_pressure(&self) -> Option<f32> {
        let bits = self.cpu_pressure.swap(NO_PRESSURE, Ordering::Relaxed);
        (bits != NO_PRESSURE).then(|| f32::from_bits(bits))
    }

    /// A stopped transport at 120 bpm, 4/4, no tracks.
    fn new(oversampling_factor: u32) -> Self {
        Self {
            playing: AtomicBool::new(false),
            playhead_samples: AtomicU64::new(0),
            tempo_bpm: AtomicF32::new(120.0),
            time_sig_num: AtomicU32::new(4),
            time_sig_den: AtomicU32::new(4),
            song_end_beats: AtomicF32::new(total_beats(TimeSignature::COMMON)),
            loop_range: AtomicLoopRange::new(),
            stop_at_loop_end: AtomicBool::new(false),
            oversampling_factor: AtomicU32::new(oversampling_factor),
            cpu_load: AtomicF32::new(0.0),
            master_volume: AtomicF32::new(100.0),
            master_pan: AtomicF32::new(50.0),
            master_level_dbfs: AtomicF32::new(f32::NEG_INFINITY),
            master_level_l_dbfs: AtomicF32::new(f32::NEG_INFINITY),
            master_level_r_dbfs: AtomicF32::new(f32::NEG_INFINITY),
            master_level_lufs: AtomicF32::new(f32::NEG_INFINITY),
            master_level_dba: AtomicF32::new(f32::NEG_INFINITY),
            tracks: Published::new(TrackGraph::default()),
            master_effects: Arc::new(EffectChain::new()),
            automation_tracks: Published::new(Vec::new()),
            midi_automation: Published::new(Vec::new()),
            pending_seek: AtomicU64::new(NO_SEEK),
            frame_clock: Arc::new(FrameClock::default()),
            output_timing: FrameTiming::default(),
            transport_stamps: TransportStampCell::default(),
            play_request_base: AtomicU64::new(0),
            audio_take: AtomicBool::new(false),
            midi_take: AtomicBool::new(false),
            captured: Arc::new(crate::live_events::CaptureQueue::new()),
            dropouts: DropoutCounters::default(),
            reset_generation: AtomicU64::new(0),
            panic_generation: AtomicU64::new(0),
            preview: PreviewPlayer::new(),
            metronome_enabled: AtomicBool::new(false),
            count_in_target_samples: AtomicU32::new(0),
            count_in_bars: AtomicU32::new(1),
            count_in_elapsed_samples: AtomicU32::new(0),
            count_in_finished: AtomicBool::new(false),
            needs_rebuild: AtomicBool::new(false),
            midi_clock_out: Arc::new(crate::midi_sync::clock_out::ClockOutQueue::new()),
            midi_clock_out_enabled: AtomicBool::new(false),
            render: RenderMode::new(),
            master_path_latency: AtomicU32::new(0),
            graph_cap: AtomicU32::new(0),
            graph_workers_peak: AtomicU32::new(0),
            cpu_pressure: AtomicU32::new(NO_PRESSURE),
            cost_log: None,
            #[cfg(test)]
            graph_hooks: parallel::GraphHooks::new(),
        }
    }

    #[cfg(test)]
    fn enable_graph_for_test(
        &self,
        pool: Arc<crate::thread_pool::ThreadPool>,
        workers: usize,
        k: Option<usize>,
    ) {
        let _ = self.graph_hooks.pool.set(pool);
        self.graph_hooks.force_k(k);
        self.graph_hooks.set_allow_render(true);
        self.graph_cap.store(workers as u32, Ordering::Relaxed);
    }

    /// Posts a Stop/seek to `beats` for the next block to apply.
    fn post_seek(&self, beats: f64) {
        self.pending_seek
            .store(beats.max(0.0).to_bits(), Ordering::Relaxed);
    }

    /// Stops the transport and puts the playhead on `beats`, resetting
    /// every instrument (`AudioEngine::stop_at`).
    fn stop_transport_at(&self, beats: f64) {
        self.playing.store(false, Ordering::Relaxed);
        // A count-in in progress (metronome-on Play, not yet actually
        // playing) is cancelled the same way -- see `start_count_in`.
        self.count_in_target_samples.store(0, Ordering::Relaxed);
        self.count_in_elapsed_samples.store(0, Ordering::Relaxed);
        self.count_in_finished.store(false, Ordering::Relaxed);
        // Posted for the callback to apply — see `pending_seek`.
        self.post_seek(beats);
        // Last, with Release: a callback that sees the new generation also
        // sees `playing == false`, so it never schedules new notes in the
        // block it resets in.
        self.reset_generation.fetch_add(1, Ordering::Release);
    }

    /// The meter the GUI last pushed.
    fn meter(&self) -> TimeSignature {
        TimeSignature::new(
            self.time_sig_num.load(Ordering::Relaxed),
            self.time_sig_den.load(Ordering::Relaxed),
        )
    }
}

impl AudioEngine {
    /// The engine on the default backend (`audio_backend::default_backend`).
    pub fn new() -> Result<Self, String> {
        crate::platform::rt::init_process_limits();
        Self::with_backend(crate::audio_backend::default_backend())
    }

    /// The engine on `backend`'s first device, at its preferred rate.
    pub fn with_backend(backend: Box<dyn AudioBackend>) -> Result<Self, String> {
        Self::with_backend_and_cost_log(backend, cost_log::CostLog::from_env())
    }

    /// `with_backend` with the cause log given instead of read from the environment.
    fn with_backend_and_cost_log(
        backend: Box<dyn AudioBackend>,
        cost_log: Option<Arc<cost_log::CostLog>>,
    ) -> Result<Self, String> {
        let device = backend
            .devices()?
            .into_iter()
            .next()
            .ok_or("no output device")?;
        let (min_rate, max_rate) = device.rate_range;
        let target_rate = device.preferred_rate;
        // The advertised range, not just the pick: a PipeWire "default"
        // device reports e.g. 1..384000 regardless of its real graph rate.
        eprintln!(
            "Audio device: {} ({}) — picked {target_rate}Hz (range {min_rate}..{max_rate})",
            device.name,
            backend.name()
        );

        let mut shared = EngineShared::new(default_oversampling_factor(target_rate));
        shared.cost_log = cost_log;
        let shared = Arc::new(shared);
        let mut engine = Self {
            backend,
            stream: None,
            sample_rate: target_rate,
            sample_rate_min: min_rate,
            sample_rate_max: max_rate,
            // 512 frames by default: responsive, and clear of the sizes
            // that crackle.
            buffer_size_frames: Some(512),
            master_effects: shared.master_effects.clone(),
            shared,
            active_render: None,
        };
        engine.rebuild_stream(target_rate, engine.buffer_size_frames)?;
        Ok(engine)
    }

    /// Where live inputs are listed and opened, for a backend whose inputs
    /// come through per-device captures; `None` when they arrive in the
    /// audio block itself.
    pub fn input_backend(&self) -> Option<Arc<dyn crate::audio_input::AudioInputBackend>> {
        match self.backend.inputs() {
            InputDelivery::PerDeviceCapture(inputs) => Some(inputs),
            InputDelivery::InBlock => None,
        }
    }

    /// The engine's block/frame clock (see `EngineShared::frame_clock`).
    #[cfg(test)]
    pub fn frame_clock(&self) -> &Arc<FrameClock> {
        &self.shared.frame_clock
    }

    /// The callback's latest transport stamps (see `take_timing`).
    pub(crate) fn transport_stamps(&self) -> TransportStamps {
        self.shared.transport_stamps.read()
    }

    /// When output frame 0 was heard, on `live_events::now_ns`'s clock;
    /// `None` before the first block.
    pub(crate) fn output_frame0_ns(&self) -> Option<i64> {
        self.shared.output_timing.frame0_ns()
    }

    /// The output's measured line on the wall clock (`clock_drift`).
    pub(crate) fn output_drift_fit(&self) -> Option<crate::clock_drift::DriftFit> {
        self.shared.output_timing.fit()
    }

    /// Tells the engine which kinds of take run: plugins see either as
    /// `CLAP_TRANSPORT_IS_RECORDING`, and the wrap rule differs
    /// (`schedule::no_wrap`).
    pub(crate) fn set_take_flags(&self, audio: bool, midi: bool) {
        self.shared.audio_take.store(audio, Ordering::Relaxed);
        self.shared.midi_take.store(midi, Ordering::Relaxed);
    }

    /// Writes one block's transport stamp by hand, as the callback would.
    #[cfg(test)]
    pub(crate) fn publish_stamp_for_test(&self, song_sample: u64, block_start_ns: u64) {
        self.shared
            .transport_stamps
            .publish_block(0, 256, song_sample, true, 0, block_start_ns);
    }

    #[cfg(test)]
    pub(crate) fn is_recording(&self) -> bool {
        self.shared.audio_take.load(Ordering::Relaxed)
            || self.shared.midi_take.load(Ordering::Relaxed)
    }

    /// GUI thread: moves every captured live event into `out`, oldest first.
    pub(crate) fn drain_captured(&self, out: &mut Vec<crate::live_events::CapturedEvent>) {
        while let Some(event) = self.shared.captured.pop() {
            out.push(event);
        }
    }

    /// The play-start count before the GUI's latest transport start: a
    /// take armed with that start begins at the next one
    /// (`take_timing::StartAnchor::PlayStart`).
    pub(crate) fn play_request_base(&self) -> u64 {
        self.shared.play_request_base.load(Ordering::Acquire)
    }

    /// See `PreviewPlayer::play`.
    pub fn preview_play(&self, buffer: Arc<AudioBuffer>) {
        self.shared.preview.play(buffer);
    }

    /// See `PreviewPlayer::play_stream`.
    pub fn preview_play_stream(&self, stream: Arc<PreviewStream>) {
        self.shared.preview.play_stream(stream);
    }

    /// Whether a stream is open (a failed rebuild, or a rate change in
    /// progress, leaves none).
    pub fn has_stream(&self) -> bool {
        self.stream.is_some()
    }

    /// The callback's heartbeat itself, for a GUI-side wait on the audio
    /// thread (`wait_while_callback_runs`).
    pub fn heartbeat_counter(&self) -> &AtomicU64 {
        self.shared.frame_clock.block_counter()
    }

    /// The callback's heartbeat: blocks processed so far.
    pub fn heartbeat(&self) -> u64 {
        self.shared.frame_clock.blocks()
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
            .with_published(|graph| graph.tracks.iter().for_each(|t| t.collect_retired()));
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
        self.refuse_while_rendering()?;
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
        self.refuse_while_rendering()?;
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
        let tracks = self.shared.published_tracks();
        let mut refused = 0;
        for track in &tracks {
            refused += usize::from(!track.reactivate_instrument(rate));
            refused += track.effects.reactivate_all(rate);
        }
        refused + self.master_effects.reactivate_all(rate)
    }

    /// Recreates only the backend stream (which re-queries the device).
    /// The old stream is dropped first (which joins its callback thread):
    /// two live streams would run two `mix_callback`s at once, breaking the
    /// single-writer rule on `playhead_samples`, the frame clock and the
    /// dropout counts.
    fn rebuild_stream(&mut self, rate: u32, frames: Option<u32>) -> Result<(), String> {
        self.stream = None;
        let callbacks = self.stream_callbacks();
        let mut stream = self.backend.open(
            StreamRequest {
                sample_rate: rate,
                buffer_frames: frames,
            },
            callbacks,
        )?;
        stream.start()?;
        crate::clap_host::publish_worker_context(stream.worker_context());
        let format = stream.format().clone();
        (self.sample_rate_min, self.sample_rate_max) = format.rate_range;
        self.sample_rate = format.sample_rate;
        if let Some(log) = &self.shared.cost_log {
            log.set_stream(frames, format.sample_rate);
        }
        self.stream = Some(stream);
        Ok(())
    }

    /// What every stream (the device's, a render's) calls: a fresh
    /// `EngineProcess` on the shared state.
    fn stream_callbacks(&self) -> StreamCallbacks {
        let shared = self.shared.clone();
        StreamCallbacks {
            make_process: Box::new(move |format: &StreamFormat| {
                Box::new(EngineProcess::new(shared, format)) as Box<dyn Process>
            }),
            events: self.shared.clone(),
            clock: self.shared.frame_clock.clone(),
        }
    }

    /// A stream rebuild would end a render.
    fn refuse_while_rendering(&self) -> Result<(), String> {
        match self.is_rendering() {
            true => Err("Not while exporting.".to_string()),
            false => Ok(()),
        }
    }

    /// Observed frames per callback, `None` before the first one.
    pub fn observed_buffer_frames(&self) -> Option<u32> {
        self.stream.as_ref()?.observed_block_frames()
    }

    pub fn add_track(&self, id: u64) -> Arc<TrackHandle> {
        let handle = self.new_track_handle(id);
        let mut tracks = self.shared.published_tracks();
        tracks.push(handle.clone());
        self.shared.publish_tracks(tracks);
        handle
    }

    /// Tests: publishes a track built outside the engine.
    #[cfg(test)]
    pub(crate) fn add_existing_track_for_test(&self, track: Arc<TrackHandle>) {
        let mut tracks = self.shared.published_tracks();
        tracks.push(track);
        self.shared.publish_tracks(tracks);
    }

    /// The track's last `Arc` held by the audio thread comes back through
    /// `collect_retired`, so the handle (and its plugins) is never dropped
    /// on the audio thread. Every track's staged routes go out in the same
    /// publish, so routes changed together with the removal land with it.
    pub fn remove_track(&self, track: &Arc<TrackHandle>) {
        let mut tracks = self.shared.published_tracks();
        tracks.retain(|t| !Arc::ptr_eq(t, track));
        self.shared.publish_tracks(tracks);
    }

    /// Replaces the whole track list with `tracks`, in that order, in one
    /// publish with every track's staged routes (undo/redo); handles left
    /// out retire like `remove_track`'s.
    pub fn set_track_order(&self, tracks: &[Arc<TrackHandle>]) {
        self.shared.publish_tracks(tracks.to_vec());
    }

    /// Publishes every track's staged routes (`TrackHandle::
    /// set_route_targets` and friends) as one graph, if any changed.
    pub fn commit_routes(&self) {
        self.shared.commit_routes();
    }

    /// Ignored while rendering, as every transport command is: the render
    /// owns the transport until `poll_render` hands it back.
    pub fn set_playing(&self, playing: bool) {
        if self.is_rendering() {
            return;
        }
        if playing && !self.shared.playing.load(Ordering::Relaxed) {
            // Before the flag: the callback can't count this start yet.
            let starts = self.shared.transport_stamps.read().play_starts;
            self.shared
                .play_request_base
                .store(starts, Ordering::Release);
        }
        self.shared.playing.store(playing, Ordering::Relaxed);
    }

    /// The song's transport as the GUI knows it: stopped while rendering.
    pub fn is_playing(&self) -> bool {
        !self.is_rendering() && self.shared.playing.load(Ordering::Relaxed)
    }

    /// Stops the transport and puts the playhead on `beats` (the start
    /// position), resetting every instrument.
    pub fn stop_at(&self, beats: f32) {
        if !self.is_rendering() {
            self.shared.stop_transport_at(beats as f64);
        }
    }

    /// Stops every sound the engine makes, whatever the transport does: the
    /// Browser's preview ends, and at the next block every instrument is
    /// reset (held notes released) and sent CC 120 (All Sound Off) and
    /// CC 123 (All Notes Off) on all 16 channels, and every effect, Master's
    /// included, reset so its tail stops (`panic_generation`). Doesn't
    /// touch the transport: the top bar's Stop calls `stop` too.
    pub fn panic(&self) {
        if self.is_rendering() {
            return;
        }
        self.shared.preview.replace_source(None);
        self.shared.panic_generation.fetch_add(1, Ordering::Release);
    }

    /// Resets every instrument and waits until it happened, for shutdown,
    /// where no further audio block may come to deliver the note-offs.
    /// Bumps the generation, then polls each track's acknowledgement every
    /// 2 ms, for at most `timeout`, stopping early once the callback's
    /// heartbeat hasn't moved for 50 ms (the stream is dead). Tracks that
    /// didn't acknowledge get `TrackHandle::reset_offline`.
    pub fn reset_all_and_wait(&self, timeout: std::time::Duration) {
        let target = self.shared.reset_generation.fetch_add(1, Ordering::Release) + 1;
        let tracks = self.shared.published_tracks();
        let unacknowledged =
            wait_for_reset_acks(&tracks, target, self.heartbeat_counter(), timeout);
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

    /// Starts a count-in of `bars` (1 or 2) at the current tempo/time signature:
    /// `playing` stays `false` (so nothing else starts early) while
    /// `mix_callback` clicks out the bar and counts down; once it
    /// finishes, `take_count_in_finished` reports it so the GUI can
    /// start playback for real. Ignores whatever `metronome_enabled` does
    /// after this point -- once started, a count-in always finishes on
    /// schedule rather than getting stuck if the toggle changes mid-way.
    pub fn start_count_in(&self, bars: u32) {
        if self.is_rendering() {
            return;
        }
        let tempo = self.shared.tempo_bpm.get().max(1.0) as f64;
        let bars = bars.clamp(1, 2);
        let bar_samples =
            count_in_total_samples(self.shared.meter(), tempo, self.sample_rate as f64, bars);
        self.shared.count_in_bars.store(bars, Ordering::Relaxed);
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
        if !self.is_rendering() {
            self.shared.post_seek(beats as f64);
        }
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

    /// Tests: renders tracks on `pool`'s workers, `workers` at most, with
    /// `k` forced (else the formula decides); renders may run on it too.
    #[cfg(test)]
    pub(crate) fn enable_graph_for_test(
        &self,
        pool: Arc<crate::thread_pool::ThreadPool>,
        workers: usize,
        k: Option<usize>,
    ) {
        self.shared.enable_graph_for_test(pool, workers, k);
    }

    /// GUI, once a frame: the most pool workers the mixer may render tracks
    /// on (`parallel::graph_cap`); 0 keeps it on the callback thread.
    pub fn set_graph_cap(&self, workers: usize) {
        let workers = workers.min(crate::thread_pool::MAX_WORKERS) as u32;
        self.shared.graph_cap.store(workers, Ordering::Relaxed);
        if let Some(log) = &self.shared.cost_log {
            log.set_threads(workers);
        }
    }

    /// The most workers the mixer may use, as the GUI last set it.
    pub fn graph_cap(&self) -> usize {
        self.shared.graph_cap.load(Ordering::Relaxed) as usize
    }

    /// The most workers any block used since the last call; resets it.
    /// GUI, once a second: the OS's CPU pressure reading for the graph's
    /// back-off (`platform::pressure::cpu_some_avg10`).
    pub fn set_cpu_pressure(&self, percent: f32) {
        self.shared
            .cpu_pressure
            .store(percent.to_bits(), Ordering::Relaxed);
    }

    pub fn take_graph_workers_peak(&self) -> usize {
        self.shared.graph_workers_peak.swap(0, Ordering::Relaxed) as usize
    }

    /// The song's end in beats, pushed every frame (at least one beat).
    pub fn set_song_end_beats(&self, beats: f32) {
        self.shared.song_end_beats.set(beats.max(1.0));
    }

    /// The loop range `[start, end)` in beats, pushed every frame; without
    /// a range, `(0, song_end)`. An unusable pair loops the whole song
    /// (`LoopSamples::resolve`).
    pub fn set_loop_range(&self, start: f32, end: f32) {
        self.shared.loop_range.store(start, end);
    }

    /// While set, the transport stops where the loop would wrap, with the
    /// playhead on the loop end (clip play, `app_clip_play.rs`).
    pub fn set_stop_at_loop_end(&self, stop: bool) {
        self.shared.stop_at_loop_end.store(stop, Ordering::Relaxed);
    }

    /// The loop range and the stop flag as last pushed, for tests.
    #[cfg(test)]
    pub(crate) fn loop_push(&self) -> ((f32, f32), bool) {
        let range = AtomicLoopRange::unpack(self.shared.loop_range.load_bits());
        (range, self.shared.stop_at_loop_end.load(Ordering::Relaxed))
    }

    /// Anything other than 1/2/4/8 acts as 1 (see `oversampling`).
    pub fn set_oversampling_factor(&self, factor: u32) {
        self.shared
            .oversampling_factor
            .store(factor, Ordering::Relaxed);
    }

    /// The master clip's oversampling factor as set now.
    #[cfg(test)]
    pub(crate) fn oversampling_factor(&self) -> u32 {
        self.shared.oversampling_factor.load(Ordering::Relaxed)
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

    /// While rendering, where the playhead goes back to afterwards.
    pub fn playhead_beats(&self) -> f32 {
        match &self.active_render {
            Some(render) => render.return_beats,
            None => self.raw_playhead_beats(),
        }
    }

    fn raw_playhead_beats(&self) -> f32 {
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

/// The engine's side of every backend stream: `mix_callback` per block,
/// with its own scratch, plus the per-callback bookkeeping around it.
/// Built fresh per stream (a rebuild recreates all of it).
struct EngineProcess {
    shared: Arc<EngineShared>,
    scratch: CallbackScratch,
    consecutive_panics: u32,
    /// The output's rate against the wall clock (`clock_drift`), fed the
    /// same observation as `output_timing`. Per stream: a rebuilt stream
    /// is a new timeline.
    drift: crate::clock_drift::DriftEstimator,
}

impl EngineProcess {
    fn new(shared: Arc<EngineShared>, format: &StreamFormat) -> Self {
        let mut scratch = CallbackScratch::new(format.out_channels, format.sample_rate);
        if shared.cost_log.is_some() {
            scratch.phases = Some(PhaseTimes::default());
        }
        // A rebuilt stream continues the transport; it isn't a fresh Play
        // or a Stop reset, so it keeps every automation override.
        scratch.routing.continue_transport(
            shared.playing.load(Ordering::Acquire),
            shared.reset_generation.load(Ordering::Acquire),
        );
        Self {
            shared,
            scratch,
            consecutive_panics: 0,
            drift: crate::clock_drift::DriftEstimator::new(
                format.sample_rate,
                crate::clock_drift::Reduce::Median,
            ),
        }
    }
}

impl Process for EngineProcess {
    fn process(&mut self, block: &mut DuplexBlock<'_>) {
        let Self {
            shared,
            scratch,
            consecutive_panics,
            drift,
        } = self;
        let (out_channels, sample_rate) = (block.out_channels, block.sample_rate);
        // Read only with the cause log on and no render running.
        let logging = shared.cost_log.is_some() && !shared.render.is_active();
        let process_start = logging.then(std::time::Instant::now);
        scratch.cost.begin_callback(block.first_frame);
        // A render's synthetic times say nothing about when the device
        // plays a frame.
        if !shared.render.is_active() {
            let heard_ns = block.callback_ns.saturating_add(block.output_latency_ns) as i64;
            shared
                .output_timing
                .observe(block.first_frame, heard_ns, sample_rate);
            if let Some(fit) = drift.observe(block.first_frame, heard_ns) {
                shared.output_timing.publish_fit(&fit);
            }
        }
        scratch.next_out_frame = block.first_frame;
        // When this callback's first frame is heard, for MIDI clock out.
        scratch.clock_out.begin_callback(
            crate::live_events::now_ns(),
            block.output_latency_ns,
            block.frames,
            sample_rate,
        );
        // A backend can hand over more frames than any buffer is sized for
        // (cpal's ALSA backend: a long default period at a high rate, or
        // the catch-up after an xrun), so render in blocks of at most
        // `MAX_BLOCK_FRAMES`. Each `mix_callback` call is a self-contained
        // block (playhead, count-in and loop wrap all advance per call), so
        // splitting a callback is exact.
        let panicked = render_in_blocks(block.output, out_channels, consecutive_panics, |b| {
            crate::lock::as_audio_thread(|| {
                mix_callback(b, out_channels, sample_rate, shared, scratch)
            });
        });
        // Counted, not printed: this is the audio thread (the GUI reports
        // `DropoutCounters`).
        DropoutCounters::add(&shared.dropouts.panicked_blocks, panicked);
        if let (Some(log), Some(start)) = (&shared.cost_log, process_start) {
            if scratch.cost.seen > 0 && !shared.render.is_active() {
                let wall_ns = start.elapsed().as_nanos() as u64;
                let entry = cost_log::CallbackEntry::assemble(
                    block,
                    wall_ns,
                    &scratch.cost,
                    shared.dropouts.xruns.load(Ordering::Relaxed),
                );
                if !log.push_callback(entry) {
                    DropoutCounters::add(&shared.dropouts.cost_log_dropped, 1);
                }
            }
        }
        if *consecutive_panics >= REBUILD_AFTER_CONSECUTIVE_PANICS {
            shared.needs_rebuild.store(true, Ordering::Release);
        }
    }
}

impl StreamEvents for EngineShared {
    fn xrun(&self) {
        self.dropouts.xruns.fetch_add(1, Ordering::Relaxed);
    }

    fn stream_error(&self, message: &str) {
        self.dropouts.stream_errors.fetch_add(1, Ordering::Relaxed);
        eprintln!("audio stream error: {message}");
    }

    /// Rebuilt by the GUI watchdog, as for a callback that keeps panicking.
    fn shutdown(&self, reason: &str) {
        self.dropouts.stream_errors.fetch_add(1, Ordering::Relaxed);
        eprintln!("audio stream ended: {reason}");
        self.needs_rebuild.store(true, Ordering::Release);
    }
}

/// Panicking blocks in a row after which the callback asks for a stream
/// rebuild: one bad block is survivable, a block that panics every time
/// (state the panic left broken) needs all of it recreated.
const REBUILD_AFTER_CONSECUTIVE_PANICS: u32 = 8;

/// Runs `mix_block` on consecutive chunks of `output` of at most
/// `effects::MAX_BLOCK_FRAMES` frames each, every chunk inside its own
/// `catch_unwind`: a panic would kill the audio thread for good while the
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

/// The transport a plugin is handed in the block after a playing engine
/// (120 BPM, 48 kHz, 256 frames) with a `song_end`-beat song and the loop
/// range `(rs, re)` was seeked to `seek_beats`, with a take `recording`:
/// for tests outside the engine that check what a plugin sees.
#[cfg(test)]
pub(crate) fn test_block_transport(
    song_end: f32,
    range: (f32, f32),
    seek_beats: f64,
    recording: bool,
) -> crate::instrument::TransportInfo {
    let shared = EngineShared::new(1);
    let mut routing = RoutingScratch::new();
    shared.song_end_beats.set(song_end);
    shared.loop_range.store(range.0, range.1);
    shared.audio_take.store(recording, Ordering::Relaxed);
    shared.playing.store(true, Ordering::Relaxed);
    begin_block(&shared, &mut routing, 48_000, 256, 0);
    shared.post_seek(seek_beats);
    begin_block(&shared, &mut routing, 48_000, 256, 256).transport
}

/// Plugin-delay-compensation arithmetic, pure so it has a direct unit
/// test. `own_latency[i]` is track `i`'s instrument + chain latency,
/// `order` a topological order of the routing graph, `out_edges[i]` the
/// tracks `i` feeds, `to_master[i]` whether it also goes to master.
/// Returns how many samples each track's final output must be delayed so
/// every path into a Bus or Group, and into master, lines up.
/// Test-only wrapper over `compute_latency_compensation_into`.
#[cfg(test)]
fn compute_latency_compensation(
    own_latency: &[u32],
    order: &[usize],
    out_edges: &[Vec<usize>],
    to_master: &[bool],
) -> Vec<u32> {
    let n = own_latency.len();
    let mut incoming_max_latency = vec![0u32; n];
    let mut effective_latency = vec![0u32; n];
    let mut compensation = vec![0u32; n];
    let mut sidechain_wait = vec![0u32; n];
    compute_latency_compensation_into(
        own_latency,
        order,
        out_edges,
        to_master,
        &mut incoming_max_latency,
        &mut effective_latency,
        &mut compensation,
        &mut sidechain_wait,
        &mut |_, _, _| 0,
        &|_| false,
    );
    compensation
}

/// Allocation-free form used per block: the three output slices are
/// caller-owned and pre-sized; the first two must be zero-filled. Returns
/// how late the latest path arrives at master.
///
/// A track feeding other tracks is delayed to the latest input arriving
/// at them, so a Bus or Group sums its sources aligned and its own
/// latency then adds once; the tracks going only to master are delayed
/// to the latest path into master. One delay per track: a track feeding
/// tracks with different input latencies, or a track *and* master, is
/// aligned for the latest of its destinations only (a known limitation).
///
/// `wait_for(track, incoming_max_latency, effective_latency_so_far)` says how
/// long a track's input has to wait for the sidechain sources of its
/// effects (they come before it in `order`); the answer is kept in
/// `sidechain_wait` and counts as part of the track's latency.
#[allow(clippy::too_many_arguments)]
fn compute_latency_compensation_into(
    own_latency: &[u32],
    order: &[usize],
    out_edges: &[Vec<usize>],
    to_master: &[bool],
    incoming_max_latency: &mut [u32],
    effective_latency: &mut [u32],
    compensation: &mut [u32],
    sidechain_wait: &mut [u32],
    wait_for: &mut dyn FnMut(usize, u32, &[u32]) -> u32,
    ignores_input: &dyn Fn(usize) -> bool,
) -> u32 {
    for &i in order {
        // A wet-frozen track folds nothing in: what routes to it is not
        // part of its lateness.
        if ignores_input(i) {
            incoming_max_latency[i] = 0;
        }
        sidechain_wait[i] = wait_for(i, incoming_max_latency[i], effective_latency);
        effective_latency[i] = own_latency[i]
            .saturating_add(incoming_max_latency[i])
            .saturating_add(sidechain_wait[i]);
        for &j in &out_edges[i] {
            incoming_max_latency[j] = incoming_max_latency[j].max(effective_latency[i]);
        }
    }
    let mut master_arrival = 0;
    for (i, edges) in out_edges.iter().enumerate().take(compensation.len()) {
        compensation[i] = edges
            .iter()
            .map(|&j| incoming_max_latency[j].saturating_sub(effective_latency[i]))
            .max()
            .unwrap_or(0);
        if to_master[i] {
            master_arrival =
                master_arrival.max(effective_latency[i].saturating_add(compensation[i]));
        }
    }
    for (i, edges) in out_edges.iter().enumerate().take(compensation.len()) {
        if edges.is_empty() {
            compensation[i] = master_arrival.saturating_sub(effective_latency[i]);
        }
    }
    master_arrival
}

#[cfg(test)]
mod latency_compensation_tests {
    use super::*;

    #[test]
    fn latencies_that_overflow_saturate_instead_of_panicking() {
        // A chain of two tracks near u32::MAX, and one at the edge.
        let own_latency = vec![u32::MAX, 1];
        let order = vec![0, 1];
        let out_edges: Vec<Vec<usize>> = vec![vec![1], vec![]];
        let compensation =
            compute_latency_compensation(&own_latency, &order, &out_edges, &[false, true]);
        assert_eq!(compensation, vec![0, 0]);

        let own_latency = vec![u32::MAX, u32::MAX - 1, 5];
        let out_edges: Vec<Vec<usize>> = vec![vec![], vec![], vec![]];
        let compensation =
            compute_latency_compensation(&own_latency, &[0, 1, 2], &out_edges, &[true; 3]);
        assert_eq!(compensation, vec![0, 1, u32::MAX - 5]);
    }
    #[test]
    fn every_track_matches_the_slowest_one_when_all_go_direct_to_master() {
        // Three tracks straight to master with latencies 0, 200, 500.
        let own_latency = vec![0, 200, 500];
        let order = vec![0, 1, 2];
        let out_edges: Vec<Vec<usize>> = vec![vec![], vec![], vec![]];
        let compensation =
            compute_latency_compensation(&own_latency, &order, &out_edges, &[true; 3]);
        assert_eq!(
            compensation,
            vec![500, 300, 0],
            "each track should be delayed up to the slowest track's own latency"
        );
    }

    #[test]
    fn a_routed_chain_accumulates_latency_along_its_own_path() {
        // 0 (100) feeds 1 (50), so 1's output is 150 late, the latest
        // path; 2 (80) goes straight to master.
        let own_latency = vec![100, 50, 80];
        let order = vec![0, 2, 1]; // 0 must precede 1; 2's own position doesn't matter here
        let out_edges: Vec<Vec<usize>> = vec![vec![1], vec![], vec![]];
        let compensation =
            compute_latency_compensation(&own_latency, &order, &out_edges, &[false, true, true]);
        // 0 is 1's only input: no delay; the bus adds its 50 once.
        assert_eq!(compensation, vec![0, 0, 70]);
    }

    #[test]
    fn a_group_sums_children_of_different_latency_aligned() {
        // Children 0 (0) and 1 (300) feed Group 2 (0); track 3 (500)
        // goes straight to master and is the latest path.
        let own = vec![0, 300, 0, 500];
        let out_edges: Vec<Vec<usize>> = vec![vec![2], vec![2], vec![], vec![]];
        let comp = compute_latency_compensation(
            &own,
            &[0, 1, 3, 2],
            &out_edges,
            &[false, false, true, true],
        );
        // Both children reach the Group at the same time.
        let at_group = own[0] + comp[0];
        assert_eq!(at_group, own[1] + comp[1]);
        // The Group's sum and track 3 reach master together.
        assert_eq!(at_group + own[2] + comp[2], own[3] + comp[3]);
        assert_eq!(comp, vec![300, 0, 200, 0]);
    }

    #[test]
    fn a_bus_with_its_own_latency_lines_up_with_a_direct_track() {
        // Children 0, 1 (0) into Bus 2 with a 500-sample lookahead; track
        // 3 (0) direct. The Bus's sources need no delay; track 3 waits.
        let own = vec![0, 0, 500, 0];
        let out_edges: Vec<Vec<usize>> = vec![vec![2], vec![2], vec![], vec![]];
        let comp = compute_latency_compensation(
            &own,
            &[0, 1, 3, 2],
            &out_edges,
            &[false, false, true, true],
        );
        assert_eq!(comp, vec![0, 0, 0, 500]);
    }

    #[test]
    fn zero_latency_everywhere_needs_no_compensation() {
        let own_latency = vec![0, 0, 0];
        let order = vec![0, 1, 2];
        let out_edges: Vec<Vec<usize>> = vec![vec![], vec![], vec![]];
        assert_eq!(
            compute_latency_compensation(&own_latency, &order, &out_edges, &[true; 3]),
            vec![0, 0, 0]
        );
    }
}

/// Everything the stream callback keeps across blocks, sized once up
/// front (for `MAX_BLOCK_FRAMES` and `ROUTING_TRACKS_RESERVED` tracks), so
/// not even the first busy block grows a buffer on the audio thread.
/// `EngineProcess` and the test harness both build it here.
struct CallbackScratch {
    /// The per-slot track scratch; slot 0 is the callback thread's, which
    /// also serves the Master chain's sidechain lookup.
    graph: parallel::GraphScratch,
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
    /// The output frame (`FrameClock`) of the next `mix_callback` block:
    /// set per backend block, advanced per rendered block.
    next_out_frame: u64,
    /// Where `mix_callback` records its per-phase timings: set while the cause
    /// log is on (or a benchmark sets it), `None` otherwise, so nothing is timed.
    phases: Option<PhaseTimes>,
    /// The chunks of the callback in progress, for the cause log.
    cost: cost_log::CostChunks,
}

/// Wall-clock ns of each phase of the last `mix_callback`, for the cause log
/// and the benchmark that models a parallel track graph.
#[derive(Default, Clone)]
struct PhaseTimes {
    begin_block: u64,
    plan_routing: u64,
    track_automation: u64,
    clip_automation: u64,
    /// The track work: the graph run or the serial loop.
    track_work: u64,
    /// Workers the graph used this chunk (0: serial), how many it invited,
    /// whether one was late, and each one's arrival after the wake.
    graph_k: u8,
    graph_invited: u8,
    graph_late: bool,
    graph_arrivals: [u32; cost_log::ARRIVALS],
    /// Test builds: indexed by track; pre-sized by the benchmark, so no
    /// allocation here.
    #[cfg(test)]
    tracks: Vec<u64>,
    render_master: u64,
}

impl PhaseTimes {
    /// Forgets the last chunk's graph run before this chunk's.
    fn begin_chunk(&mut self) {
        self.graph_k = 0;
        self.graph_invited = 0;
        self.graph_late = false;
        self.graph_arrivals = [cost_log::NO_ARRIVAL; cost_log::ARRIVALS];
    }
}

/// Adds the time from its creation to its drop to one track's slot.
#[cfg(test)]
struct TrackTimer<'a> {
    times: Option<&'a mut PhaseTimes>,
    index: usize,
    start: std::time::Instant,
}

#[cfg(test)]
impl Drop for TrackTimer<'_> {
    fn drop(&mut self) {
        if let Some(slot) = self
            .times
            .as_mut()
            .and_then(|times| times.tracks.get_mut(self.index))
        {
            *slot = self.start.elapsed().as_nanos() as u64;
        }
    }
}

impl CallbackScratch {
    fn new(out_channels: usize, sample_rate: u32) -> Self {
        Self {
            graph: parallel::GraphScratch::new(),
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
            next_out_frame: 0,
            phases: None,
            cost: cost_log::CostChunks::new(),
        }
    }

    /// The start of a timed phase, `None` unless timing is on.
    fn phase_start(&self) -> Option<std::time::Instant> {
        self.phases.as_ref().map(|_| std::time::Instant::now())
    }

    /// Stores the time since `start` through `slot`.
    fn phase_end(
        &mut self,
        start: Option<std::time::Instant>,
        slot: fn(&mut PhaseTimes) -> &mut u64,
    ) {
        if let (Some(start), Some(times)) = (start, self.phases.as_mut()) {
            *slot(times) = start.elapsed().as_nanos() as u64;
        }
    }
}

/// The most output channels a track task's scratch is sized for. More
/// grows it once, on the audio thread: rare enough to accept.
const MAX_GRAPH_CHANNELS: usize = 8;

/// Everything one track's render writes besides the track's own buffers:
/// owned by whoever runs the task, so tasks never share a scratch.
struct TaskScratch {
    /// The track's signal while it is rendered.
    track: Vec<f32>,
    /// Reused sidechain-lookup scratch.
    sidechain: Vec<f32>,
    /// Stereo-interleaved live input.
    input: Vec<f32>,
    /// What the tracks feeding this one routed in, summed.
    received: Vec<f32>,
    /// Deferred note emission (see `queue_onset`).
    note_offs: Vec<(u8, u8, u32)>,
    note_ons: Vec<Onset>,
}

impl TaskScratch {
    fn new() -> Self {
        let samples = crate::effects::MAX_BLOCK_FRAMES * MAX_GRAPH_CHANNELS;
        Self {
            track: Vec::with_capacity(samples),
            sidechain: Vec::with_capacity(samples),
            input: Vec::with_capacity(crate::effects::MAX_BLOCK_FRAMES * 2),
            received: Vec::with_capacity(samples),
            note_offs: Vec::with_capacity(NOTES_RESERVED),
            note_ons: Vec::with_capacity(NOTES_RESERVED),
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
    /// How long each track's input waits for the sidechain sources of its
    /// effects (`compute_latency_compensation_into`).
    sidechain_wait: Vec<u32>,
    /// Frames since the loop last wrapped, as of the end of the previous
    /// block; `u64::MAX` after a seek or start and while stopped.
    frames_since_wrap: u64,
    /// `in_edges[j]`: every `(source, gain)` routed into `j`, in `order` of
    /// the source (then edge order), so a pulled sum adds in the order the
    /// old push did.
    in_edges: Vec<Vec<(usize, f32)>>,
    /// Where each track sits in `order`.
    pos: Vec<usize>,
    /// Names this block's writes to the per-track buffers (`Stamped`: a
    /// stamp equal to it means "written this block"). Starts at 1; a stamp
    /// starts at 0. Advances after Master, which reads the tracks' buffers.
    block_serial: u64,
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
    /// "This pass ends at the loop range's end", else at the song end
    /// (`schedule::wrap_plan`). Set by every wrap; re-decided from the
    /// playhead only on a seek, a fresh Play, a range change and when
    /// recording stops.
    wrap_to_range: bool,
    /// The loop range the previous block saw (its packed bits, `None` when
    /// unusable or before the first block), to spot a change.
    last_loop_range: Option<Option<u64>>,
    /// The previous block ran with a take (no wrap).
    was_no_wrap: bool,
    /// A MIDI take began while a loop range was set and the pass was
    /// heading for its end: the take may keep wrapping there. Cleared when
    /// no take runs.
    started_in_range: bool,
    /// The previous block ran with a MIDI take.
    was_midi_take: bool,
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
            sidechain_wait: Vec::with_capacity(tracks),
            frames_since_wrap: u64::MAX,
            in_edges: (0..tracks)
                .map(|_| Vec::with_capacity(ROUTING_EDGES_RESERVED))
                .collect(),
            pos: Vec::with_capacity(tracks),
            block_serial: 1,
            master_gain_curve: Vec::with_capacity(crate::effects::MAX_BLOCK_FRAMES),
            last_master_gain: f32::NAN,
            last_master_pan_l: f32::NAN,
            last_master_pan_r: f32::NAN,
            prev_block_start_ns: 0,
            wrapped_mid_block: false,
            last_reset_generation: 0,
            was_playing: false,
            last_tempo: f32::NAN,
            wrap_to_range: true,
            last_loop_range: None,
            was_no_wrap: false,
            started_in_range: false,
            was_midi_take: false,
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
        resize_vov(&mut self.in_edges, n);
        self.pos.resize(n, 0);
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
        self.sidechain_wait.resize(n, 0);
        self.sidechain_wait.fill(0);
        self.order.clear();
        self.queue.clear();
        self.automation_writes.clear();
    }
}

/// The one pan law, the Mixer's: constant power, `pan` 0 (left) ..= 1
/// (right), as the (left, right) gains; -3 dB each at the center.
pub(crate) fn pan_law(pan: f32) -> (f32, f32) {
    let pan = pan.clamp(0.0, 1.0);
    ((1.0 - pan).sqrt(), pan.sqrt())
}

/// The Master's balance law: `pan` 0 (left) ..= 1 (right) as the (left,
/// right) gains. Unity at the centre, so a centred Master leaves the mix
/// untouched; turned to one side it only lowers the other side, linearly to
/// silence at the end.
pub(crate) fn master_balance(pan: f32) -> (f32, f32) {
    let pan = pan.clamp(0.0, 1.0);
    ((2.0 * (1.0 - pan)).min(1.0), (2.0 * pan).min(1.0))
}

/// The input stage's (left, right) gains: [`pan_law`] scaled to unity at
/// the center, so a centered Input pan leaves the signal exactly as the
/// gain alone would (`x / x` is exactly 1) and a hard pan keeps the
/// power of a mono source. `gain`/`pan` in the knobs' 0..100 units.
pub(crate) fn input_stage_gains(gain: f32, pan: f32) -> (f32, f32) {
    let gain = gain / 100.0;
    let (l, r) = pan_law(pan / 100.0);
    let (center, _) = pan_law(0.5);
    (gain * (l / center), gain * (r / center))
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
    // measured across the whole function. With the track graph on, tracks run
    // on workers too: per-track and per-plugin loads are measured on whichever
    // thread ran them, so their sum may exceed this callback's wall time.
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
    let rendering = shared.render.is_active();
    if let Some(phases) = scratch.phases.as_mut() {
        phases.begin_chunk();
    }
    // Mixed in first so it passes through the master chain/pan/clip like
    // everything else.
    if !rendering {
        shared.preview.process_into(output, out_channels);
    }

    let frame_count = output.len() / out_channels;
    let timer = scratch.phase_start();
    let clock = begin_block(
        shared,
        &mut scratch.routing,
        sample_rate,
        frame_count,
        scratch.next_out_frame,
    );
    scratch.phase_end(timer, |p| &mut p.begin_block);
    shared.transport_stamps.publish_block(
        scratch.next_out_frame,
        frame_count as u64,
        clock.effective_base,
        clock.is_playing,
        heard_lateness(shared),
        clock.transport.system_time_ns as u64,
    );
    scratch.next_out_frame += frame_count as u64;
    scratch.clock_out.process_block(
        shared.midi_clock_out_enabled.load(Ordering::Relaxed) && !rendering,
        &crate::midi_sync::clock_out::ClockBlock {
            is_playing: clock.is_playing,
            seeked: clock.seeked,
            base_sample: clock.base_sample,
            frame_count,
            wrap_at: clock.wrap_at,
            loop_start: clock.loop_start,
            tempo: clock.tempo64,
            sample_rate: clock.sr64,
        },
        &shared.midi_clock_out,
    );
    let caller = scratch.graph.caller();
    if caller.track.len() != output.len() {
        caller.track.resize(output.len(), 0.0);
    }

    // Everything the GUI published since the last block, installed before
    // anything reads it, so the whole block sees one consistent state.
    shared.tracks.refresh();
    shared.automation_tracks.refresh();
    shared.midi_automation.refresh();
    // `current` can't miss: only this thread locks it.
    if let Some(graph) = shared.tracks.current() {
        let tracks: &[Arc<TrackHandle>] = &graph.tracks;
        for track in tracks.iter() {
            track.refresh_published();
            if let Some(ratio) = clock.tempo_rescale {
                track.rescale_note_off_deadlines(ratio);
            }
        }
        // Planned first: automation on a slot is read at the song position
        // its audio carries, which needs the latencies.
        let timer = scratch.phase_start();
        let master_path_latency =
            plan_routing(tracks, &graph.routes, &mut scratch.routing, output, &clock);
        scratch.phase_end(timer, |p| &mut p.plan_routing);
        shared
            .master_path_latency
            .store(master_path_latency, Ordering::Relaxed);
        let timer = scratch.phase_start();
        apply_track_automation(
            shared,
            tracks,
            &mut scratch.routing,
            &clock,
            master_path_latency,
        );
        scratch.phase_end(timer, |p| &mut p.track_automation);
        let timer = scratch.phase_start();
        send_clip_automation(shared, tracks, &mut scratch.routing, &clock);
        scratch.phase_end(timer, |p| &mut p.clip_automation);
        render_tracks(
            shared,
            tracks,
            scratch,
            output,
            out_channels,
            sample_rate,
            &clock,
        );
        if !rendering {
            push_track_costs(shared, tracks, scratch);
        }
    }

    let graph = shared.tracks.current();
    let tracks: &[Arc<TrackHandle>] = match &graph {
        Some(g) => &g.tracks,
        None => &[],
    };
    let timer = scratch.phase_start();
    render_master(
        shared,
        tracks,
        scratch,
        output,
        out_channels,
        sample_rate,
        &clock,
    );
    scratch.phase_end(timer, |p| &mut p.render_master);
    // After Master: its chain reads the tracks' buffers by this block's serial.
    scratch.routing.block_serial += 1;

    if clock.is_playing {
        // Without a wrap the playhead may land exactly on the loop end;
        // the next block then wraps at offset 0 (`schedule::wrap_plan`).
        shared
            .playhead_samples
            .store(clock.next_playhead, Ordering::Relaxed);
    }

    // Off the clock, a render has no real-time budget to overrun.
    if !rendering {
        report_load(frame_count);
        if let Some(phases) = scratch.phases.as_ref() {
            let ns = |v: u64| v.min(u64::from(u32::MAX)) as u32;
            let record = cost_log::ChunkRecord {
                frames: frame_count as u32,
                begin_block: ns(phases.begin_block),
                plan_routing: ns(phases.plan_routing),
                track_automation: ns(phases.track_automation),
                clip_automation: ns(phases.clip_automation),
                tracks: ns(phases.track_work),
                render_master: ns(phases.render_master),
                wall: ns(block_start.elapsed().as_nanos() as u64),
                k: phases.graph_k,
                invited: phases.graph_invited,
                late_worker: phases.graph_late,
                arrivals: phases.graph_arrivals,
            };
            scratch.cost.push(record);
        }
    }
}

/// Cause log: one entry per track for the chunk whose track work just ended,
/// from each track's `last_cost_ns`. The callback is the only producer.
fn push_track_costs(shared: &EngineShared, tracks: &[Arc<TrackHandle>], scratch: &CallbackScratch) {
    let (Some(log), true) = (&shared.cost_log, scratch.phases.is_some()) else {
        return;
    };
    let (first_frame, chunk) = (scratch.cost.first_frame, scratch.cost.next_index());
    for track in tracks {
        let pushed = log.push_track(cost_log::TrackCostEntry {
            first_frame,
            chunk,
            track_id: track.id(),
            wall_ns: track.last_cost_ns.load(Ordering::Relaxed),
        });
        if !pushed {
            DropoutCounters::add(&shared.dropouts.cost_log_dropped, 1);
        }
    }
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
    /// `EngineShared::panic_generation` as this block found it.
    panic_generation: u64,
    is_playing: bool,
    /// The playhead as this block found it.
    base_sample: u64,
    /// The master fader, linear.
    master: f32,
    tempo64: f64,
    sr64: f64,
    /// See `loop_wrap_offset`.
    wrap_at: Option<u32>,
    /// Where song time continues after a wrap (the loop range start).
    loop_start: u64,
    /// Where the next block starts (`WrapPlan::next_playhead`).
    next_playhead: u64,
    /// Where this block's song time starts (see `begin_block`).
    effective_base: u64,
    /// A render runs (`render.rs`).
    rendering: bool,
    /// While rendering, where the stop beat falls in this block (see
    /// `render::stop_offset`): clip scheduling stops there and every
    /// scheduled note ends; 0 from the stop beat on. `None` otherwise.
    stop_offset: Option<u32>,
    song_pos_beats: f64,
    override_epoch: u64,
    transport: crate::instrument::TransportInfo,
    /// Frames from the loop's last wrap to the start of this block, or
    /// `u64::MAX` (see `TransportInfo::delayed`).
    frames_since_wrap: u64,
}

/// How many output frames after a block's first frame its audio is heard:
/// the path compensation (last block's plan), the Master chain and the
/// master clip's fixed delay. Take timing maps a song position to the frame
/// it is heard at with it.
fn heard_lateness(shared: &EngineShared) -> u64 {
    let factor = shared.oversampling_factor.load(Ordering::Relaxed);
    shared.master_path_latency.load(Ordering::Relaxed) as u64
        + shared.master_effects.total_latency_samples() as u64
        + crate::oversampling::latency_frames(factor) as u64
}

/// `mix_callback`'s first phase: applies a pending Stop/seek, reads the
/// transport, finds the loop wrap, and ends every automation override
/// at the start of a new pass.
fn begin_block(
    shared: &EngineShared,
    routing_scratch: &mut RoutingScratch,
    sample_rate: u32,
    frame_count: usize,
    out_frame: u64,
) -> BlockClock {
    let EngineShared {
        playing,
        playhead_samples,
        tempo_bpm,
        time_sig_num,
        time_sig_den,
        song_end_beats,
        loop_range,
        stop_at_loop_end,
        master_volume,
        pending_seek,
        reset_generation,
        panic_generation,
        audio_take,
        midi_take,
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
    // Loaded before `playing`, with Acquire pairing with the Release
    // `fetch_add` at the end of `AudioEngine::stop_at`: stop stores `playing =
    // false` first, so a block that sees the new generation also sees the
    // transport stopped and never schedules notes in the block it resets.
    let reset_generation = reset_generation.load(Ordering::Acquire);
    let panic_generation = panic_generation.load(Ordering::Acquire);
    let mut is_playing = playing.load(Ordering::Relaxed);
    let tempo = tempo_bpm.get().max(1.0);
    // `playhead_samples` has exactly one writer, this callback: a GUI
    // Stop/seek posts its beat here instead, converted at this block's
    // tempo, so a tempo change posted alongside it can't move it.
    let target = pending_seek.swap(NO_SEEK, Ordering::Relaxed);
    let seeked = target != NO_SEEK;
    if seeked {
        let beats = f64::from_bits(target);
        let samples = beats_to_sample(beats, tempo as f64, sample_rate as f64).max(0) as u64;
        playhead_samples.store(samples, Ordering::Relaxed);
    }
    // The playhead is kept in samples, so a tempo change alone would move
    // its beat position (at bar 33 a 120 -> 128 BPM change jumped it
    // eight beats ahead). Rescaling it keeps the song where it was. A
    // seek applied this block was already converted at the new tempo.
    let tempo_rescale = rescale_ratio(routing_scratch.last_tempo, tempo, seeked);
    routing_scratch.last_tempo = tempo;
    let mut base_sample = playhead_samples.load(Ordering::Relaxed);
    if let Some(ratio) = tempo_rescale {
        base_sample = (base_sample as f64 * ratio).round() as u64;
        playhead_samples.store(base_sample, Ordering::Relaxed);
    }
    let master = master_volume.get() / 100.0;
    let sr64 = sample_rate as f64;
    let tempo64 = tempo as f64;
    // The loop wraps inside this callback, at its exact frame, to the loop
    // range's start (see `schedule::wrap_plan`, `schedule_block`). The
    // loop is always on: without a range it is the whole song, `(0,
    // song_end)`, and both are pushed every frame.
    let loop_samples = LoopSamples::resolve(
        loop_range.load_bits(),
        song_end_beats.get().max(1.0) as f64,
        tempo64,
        sr64,
        frame_count,
    );
    let audio_take = audio_take.load(Ordering::Relaxed);
    let midi_take = midi_take.load(Ordering::Relaxed);
    let recording = audio_take || midi_take;
    // A render plays straight through, as a take does.
    let rendering = shared.render.is_active();
    let started = is_playing && !routing_scratch.was_playing;
    let range_key = loop_samples.valid.then(|| loop_range.load_bits());
    // The pass a MIDI take begins in decides whether it may loop: only a
    // range it started inside, with the pass heading for the range end.
    // The latch is judged as the re-decision below would leave it.
    if !recording {
        routing_scratch.started_in_range = false;
    } else if midi_take && !routing_scratch.was_midi_take {
        let relatch = seeked || started || routing_scratch.last_loop_range != Some(range_key);
        let latched = if relatch {
            base_sample < loop_samples.end
        } else {
            routing_scratch.wrap_to_range
        };
        // The GUI pushes (0, song end) for "no range": that is no range.
        let real_range = loop_samples.valid
            && !(loop_samples.start == 0 && loop_samples.end == loop_samples.song_end);
        routing_scratch.started_in_range = real_range && latched;
    }
    routing_scratch.was_midi_take = midi_take;
    let no_wrap =
        schedule::no_wrap(audio_take, midi_take, routing_scratch.started_in_range) || rendering;
    // Where this pass ends is latched (`wrap_to_range`), and re-decided
    // from the playhead only when the playhead or the range moved for
    // another reason than playing on.
    if seeked
        || started
        || routing_scratch.last_loop_range != Some(range_key)
        || (routing_scratch.was_no_wrap && !no_wrap)
    {
        routing_scratch.wrap_to_range = base_sample < loop_samples.end;
    }
    routing_scratch.last_loop_range = Some(range_key);
    routing_scratch.was_no_wrap = no_wrap;
    let mut plan = if is_playing {
        wrap_plan(
            base_sample,
            frame_count,
            loop_samples.start,
            loop_samples.end,
            loop_samples.song_end,
            no_wrap,
            routing_scratch.wrap_to_range,
        )
    } else {
        WrapPlan {
            wrap_at: None,
            loop_start: loop_samples.start,
            cycle_to_range: base_sample < loop_samples.end,
            next_playhead: base_sample,
            latch: routing_scratch.wrap_to_range,
        }
    };
    // Clip play past the audible content: where the loop would wrap, stop
    // with the playhead parked on the end this pass heads for. A block that
    // starts on the end plays nothing; a block that crosses it plays on
    // (up to one block) and parks at the end.
    if is_playing && plan.wrap_at.is_some() && stop_at_loop_end.load(Ordering::Relaxed) {
        let end = if routing_scratch.wrap_to_range {
            loop_samples.end
        } else {
            loop_samples.song_end
        };
        playing.store(false, Ordering::Relaxed);
        if plan.wrap_at == Some(0) {
            is_playing = false;
        }
        plan = WrapPlan {
            wrap_at: None,
            loop_start: plan.loop_start,
            cycle_to_range: routing_scratch.wrap_to_range,
            next_playhead: end,
            latch: routing_scratch.wrap_to_range,
        };
        playhead_samples.store(end, Ordering::Relaxed);
    }
    routing_scratch.wrap_to_range = plan.latch;
    let wrap_at = plan.wrap_at;
    // How long ago the loop wrapped, for the transport a latent path sees.
    let frames_since_wrap = if seeked || started || !is_playing {
        u64::MAX
    } else if wrap_at == Some(0) {
        0
    } else {
        routing_scratch.frames_since_wrap
    };
    routing_scratch.frames_since_wrap = match wrap_at {
        _ if !is_playing => u64::MAX,
        Some(w) if w > 0 => (frame_count as u64).saturating_sub(w as u64),
        _ => frames_since_wrap.saturating_add(frame_count as u64),
    };
    // A new pass through the song (a loop wrap, a Stop reset, a fresh Play)
    // hands every parameter the user took over back to automation: one
    // counter bump, no control visited.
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
    let effective_base = if wrap_at == Some(0) {
        plan.loop_start
    } else {
        base_sample
    };
    let song_pos_beats = effective_base as f64 / sr64 / 60.0 * tempo64;
    let stop_offset = rendering.then(|| {
        let stop = beats_to_sample(shared.render.stop_beats(), tempo64, sr64).max(0) as u64;
        render::stop_offset(effective_base, frame_count, stop)
    });
    // No cycle while rendering ("both 0 when the engine does not loop").
    let (loop_start_beats, loop_end_beats) = if rendering {
        (0.0, 0.0)
    } else if plan.cycle_to_range {
        (loop_samples.start_beats, loop_samples.end_beats)
    } else {
        (loop_samples.start_beats, loop_samples.song_end_beats)
    };
    let transport = crate::instrument::TransportInfo {
        tempo_bpm: tempo,
        time_sig_num: time_sig_num.load(Ordering::Relaxed),
        time_sig_den: time_sig_den.load(Ordering::Relaxed),
        playing: is_playing,
        song_pos_beats,
        // The cycle this block's position plays: from the range start to
        // the range end, or to the song end past it.
        loop_start_beats,
        loop_end_beats,
        recording,
        no_wrap,
        playhead_samples: effective_base,
        frame_clock: out_frame,
        system_time_ns: block_start_ns.min(i64::MAX as u64) as i64,
    };
    BlockClock {
        frames_since_wrap,
        frame_count,
        live_timing,
        seeked,
        tempo_rescale,
        reset_generation,
        panic_generation,
        is_playing,
        base_sample,
        master,
        tempo64,
        sr64,
        wrap_at,
        loop_start: plan.loop_start,
        next_playhead: plan.next_playhead,
        effective_base,
        rendering,
        stop_offset: stop_offset.flatten(),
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

/// The metronome click, mixed onto `output` after the master chain (a master
/// Limiter never ducks it). The music of song sample `s` leaves the chain
/// `master_path_latency + chain latency` frames late, so a playing click is
/// delayed by the same (`Metronome::delayed`) to land with its beat; a
/// count-in has no music to align with and is not.
fn render_metronome(
    shared: &EngineShared,
    metronome: &mut Metronome,
    output: &mut [f32],
    out_channels: usize,
    sample_rate: u32,
    clock: &BlockClock,
) {
    let meter = shared.meter();
    let EngineShared {
        metronome_enabled,
        count_in_bars,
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
        base_sample,
        wrap_at,
        loop_start,
        ..
    } = *clock;
    // Rendered in one pass from frame 0: up to each click (in block order),
    // then the click is (re)started, then on to the block's end, so a click
    // still ringing from a previous block carries through. A count-in bar
    // takes priority over clicking while playing (`playing` stays false
    // throughout a count-in, so the two never actually overlap).
    let count_in_left = count_in_target_samples.load(Ordering::Relaxed);
    let delay = if count_in_left > 0 {
        0
    } else {
        (shared.master_path_latency.load(Ordering::Relaxed) as usize)
            .saturating_add(shared.master_effects.total_latency_samples() as usize)
    };
    let mut rendered = 0;
    let mut on_click = |offset: usize, accent: bool| {
        render_click(
            metronome,
            output,
            out_channels,
            sample_rate,
            rendered,
            offset,
            delay,
        );
        rendered = offset;
        metronome.trigger(accent, sample_rate);
    };
    if count_in_left > 0 {
        let elapsed_before = count_in_elapsed_samples.load(Ordering::Relaxed);
        let elapsed_after = (elapsed_before + frame_count as u32).min(count_in_left);
        // One bar counted from the count-in's own start (not the song's
        // playhead): its first unit is the accented downbeat.
        count_in_clicks(
            meter,
            tempo64,
            sr64,
            elapsed_before,
            elapsed_after,
            count_in_bars.load(Ordering::Relaxed),
            &mut on_click,
        );
        if elapsed_after >= count_in_left {
            count_in_target_samples.store(0, Ordering::Relaxed);
            count_in_elapsed_samples.store(0, Ordering::Relaxed);
            count_in_finished.store(true, Ordering::Relaxed);
        } else {
            count_in_elapsed_samples.store(elapsed_after, Ordering::Relaxed);
        }
    } else if is_playing && metronome_enabled.load(Ordering::Relaxed) {
        // Song-time beat units on each side of a loop wrap.
        block_clicks(
            meter,
            tempo64,
            sr64,
            base_sample,
            frame_count,
            wrap_at,
            loop_start,
            &mut on_click,
        );
    }
    render_click(
        metronome,
        output,
        out_channels,
        sample_rate,
        rendered,
        frame_count,
        delay,
    );
}

/// Mixes whatever click is ringing into frames `from..to` of `output`.
fn render_click(
    metronome: &mut Metronome,
    output: &mut [f32],
    out_channels: usize,
    sample_rate: u32,
    from: usize,
    to: usize,
    delay: usize,
) {
    for frame in from..to {
        if metronome.remaining == 0 && metronome.tail == 0 {
            return;
        }
        let s = metronome.next_sample(sample_rate);
        let s = metronome.delayed(s, delay);
        mix_preview_frame(output, out_channels, frame, s, s);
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
    master_path_latency: u32,
) {
    let EngineShared {
        automation_tracks,
        master_effects,
        ..
    } = shared;
    let BlockClock {
        is_playing,
        stop_offset,
        ..
    } = *clock;
    if let Some(automation_tracks) = automation_tracks.current() {
        // Past a render's stop beat every value holds where it was.
        if is_playing && stop_offset != Some(0) {
            let writes = &mut routing_scratch.automation_writes;
            writes.clear();
            for auto_track in automation_tracks.iter() {
                let Some(target) = auto_track.target else {
                    continue;
                };
                // A slot's parameter is read where its audio is in the song,
                // so a ramp lands with the sound it shapes.
                let late = slot_input_latency(
                    shared,
                    tracks,
                    &routing_scratch.incoming_max_latency,
                    &routing_scratch.sidechain_wait,
                    master_path_latency,
                    target,
                );
                let song_pos_beats = clock
                    .transport
                    .delayed(late, clock.sr64 as u32, clock.frames_since_wrap)
                    .song_pos_beats;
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
                    // The track's own knobs (`parameters::strip`).
                    crate::parameters::ParameterOwner::TrackStrip(track_id) => {
                        if let Some(handle) = tracks.iter().find(|t| t.id() == track_id) {
                            match index {
                                crate::parameters::strip::VOLUME => {
                                    handle.volume_control.apply_automated_percent(value_percent)
                                }
                                crate::parameters::strip::PAN => {
                                    handle.pan_control.apply_automated_percent(value_percent)
                                }
                                crate::parameters::strip::INPUT_GAIN => handle
                                    .input_gain_control
                                    .apply_automated_percent(value_percent),
                                crate::parameters::strip::INPUT_PAN => handle
                                    .input_pan_control
                                    .apply_automated_percent(value_percent),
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

/// How late the audio is at the input of the effect slot a parameter
/// belongs to (0 for anything that is not a slot): the track's instrument
/// and incoming paths, its sidechain wait, and the slots before it.
fn slot_input_latency(
    shared: &EngineShared,
    tracks: &[Arc<TrackHandle>],
    incoming_max_latency: &[u32],
    sidechain_wait: &[u32],
    master_path_latency: u32,
    target: crate::parameters::ParameterId,
) -> u32 {
    let crate::parameters::ParameterId::PluginParam(owner, _) = target;
    match owner {
        crate::parameters::ParameterOwner::TrackEffect(track_id, slot_id) => {
            let Some(i) = tracks.iter().position(|t| t.id() == track_id) else {
                return 0;
            };
            let base = tracks[i]
                .instrument_latency_in_use()
                .saturating_add(incoming_max_latency.get(i).copied().unwrap_or(0))
                .saturating_add(sidechain_wait.get(i).copied().unwrap_or(0));
            tracks[i]
                .effects
                .latency_before_slot(slot_id, base)
                .unwrap_or(0)
        }
        crate::parameters::ParameterOwner::MasterEffect(slot_id) => shared
            .master_effects
            .latency_before_slot(slot_id, master_path_latency)
            .unwrap_or(0),
        _ => 0,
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
        stop_offset,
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
        if is_playing && stop_offset != Some(0) {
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
/// the rendering order, plugin-delay compensation, and every track's
/// `output` sized for the block. Returns how late the latest path into
/// master is.
fn plan_routing(
    tracks: &[Arc<TrackHandle>],
    routes: &[GraphRoutes],
    routing_scratch: &mut RoutingScratch,
    output: &[f32],
    clock: &BlockClock,
) -> u32 {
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
        in_edges,
        pos,
        in_degree,
        queue,
        processed,
        order,
        own_latency,
        incoming_max_latency,
        effective_latency,
        compensation,
        sidechain_wait,
        master_gain_curve,
        last_master_gain,
        ..
    } = routing_scratch;
    master_gain_curve.resize(frame_count, 1.0);
    master_gain_curve.fill(1.0);
    *last_master_gain = ramp_gain(master_gain_curve, 0, 1, *last_master_gain, master);

    // Snapshot the routing graph as indices into `tracks`: any track can
    // feed any other, so rendering order is a topological sort.
    for (i, track_routes) in routes.iter().enumerate().take(n) {
        for &(j, gain) in &track_routes.to_tracks {
            out_edges[i].push(j);
            out_gains[i].push(gain / 100.0);
        }
        direct_to_master[i] = track_routes.to_master.is_some();
        direct_to_master_gain[i] = track_routes.to_master.unwrap_or(0.0) / 100.0;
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

    for (p, &i) in order.iter().enumerate() {
        pos[i] = p;
    }
    // The audio edges again, by destination, in the order sources render:
    // a track pulls its inputs from these.
    for &src in order.iter() {
        for (k, &dst) in out_edges[src].iter().enumerate() {
            in_edges[dst].push((src, out_gains[src][k]));
        }
    }

    // Plugin-delay compensation, recomputed every block (cheap, scalar,
    // and needs no invalidation when a plugin's latency changes):
    // effective latency propagates along `out_edges` in topological
    // order, and each track is delayed to its destinations' latest input.
    for (i, track) in tracks.iter().enumerate() {
        own_latency[i] = track.own_latency();
    }
    // A track whose effect keys on a slower track waits for it: the tap
    // is as late as the source's effective latency.
    let mut wait_for = |i: usize, incoming: u32, effective: &[u32]| -> u32 {
        // A wet file has nothing to wait for: its chain is not running.
        if tracks[i].frozen_mode() == FROZEN_WET {
            return 0;
        }
        let base = tracks[i]
            .instrument_latency_in_use()
            .saturating_add(incoming);
        tracks[i].effects.sidechain_wait(base, |id| {
            let j = tracks.iter().position(|t| t.id() == id)?;
            effective.get(j).copied()
        })
    };
    let master_arrival = compute_latency_compensation_into(
        own_latency,
        order,
        out_edges,
        direct_to_master,
        incoming_max_latency,
        effective_latency,
        compensation,
        sidechain_wait,
        &mut wait_for,
        &|i| tracks[i].frozen_mode() == FROZEN_WET,
    );

    // Size every track's output for this block; a rendering track fully
    // overwrites it, so nothing is cleared.
    for track in tracks.iter() {
        if let Ok(mut out) = track.output.try_write_ignore_poison() {
            if out.len() != output.len() {
                out.resize(output.len(), 0.0);
            }
        }
    }
    master_arrival
}

/// Resolves a sidechain source id to that track's latest `sidechain_tap`,
/// copied into the caller-owned scratch (no allocation once sized). One
/// scratch is enough: slots run strictly in sequence, and the topological
/// order guarantees the source's tap for this block is already written
/// (Master runs after every track). A busy tap counts in `misses`.
///
/// Returns how late the tap is against the song: the source's effective
/// latency, since the tap is taken after its effects and before the
/// compensation delay.
fn copy_sidechain_tap(
    tracks: &[Arc<TrackHandle>],
    effective_latency: &[u32],
    source_id: u64,
    serial: u64,
    block_len: usize,
    scratch: &mut Vec<f32>,
    misses: &AtomicU64,
) -> Option<u32> {
    let index = tracks.iter().position(|t| t.id() == source_id)?;
    let tap = &tracks[index].sidechain_tap;
    let latency = effective_latency.get(index).copied().unwrap_or(0);
    if !tap.is_current(serial) {
        // The source did not publish this block (muted, skipped or busy): it
        // keys silence, not its last block repeated. Within the scratch's
        // capacity, so no allocation.
        scratch.clear();
        scratch.resize(block_len, 0.0);
        return Some(latency);
    }
    let copied = tap.read(serial, |tap| {
        if scratch.len() != tap.len() {
            scratch.resize(tap.len(), 0.0);
        }
        scratch.copy_from_slice(tap);
    });
    if copied.is_none() {
        DropoutCounters::add(misses, 1);
        return None;
    }
    Some(latency)
}

/// Copies the source track's block of notes into the caller-owned
/// scratch for a slot that takes them (no allocation once sized). `false`
/// when the track wrote no log this block (muted, unlistened, skipped or
/// busy): a note it began must end.
fn copy_note_log(
    source: &TrackHandle,
    serial: u64,
    scratch: &mut Vec<crate::note_log::TapEvent>,
    misses: &AtomicU64,
) -> bool {
    source.copy_note_log(serial, scratch, misses)
}

/// Renders every track in `plan_routing`'s order, then does what needs the
/// finished tracks: the sum into Master and the render's stems.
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
        graph,
        routing: routing_scratch,
        phases: phase_times,
        ..
    } = scratch;
    let RoutingScratch {
        out_edges,
        direct_to_master,
        direct_to_master_gain,
        in_edges,
        pos,
        block_serial,
        order,
        compensation,
        sidechain_wait,
        incoming_max_latency,
        effective_latency,
        master_gain_curve,
        ..
    } = &*routing_scratch;
    let rendering = clock.rendering;
    let ctx = GraphCtx {
        shared,
        tracks,
        clock,
        out_channels,
        sample_rate,
        block_serial: *block_serial,
        pos,
        out_edges,
        in_edges,
        compensation,
        sidechain_wait,
        incoming_max_latency,
        effective_latency,
        // What a delivered live event needs to be dated on the song's timeline.
        capture: crate::live_events::BlockCapture {
            base_sample: clock.effective_base,
            wrap_at: clock.wrap_at,
            loop_start_sample: clock.loop_start,
            tempo_bpm: clock.tempo64,
            sample_rate: clock.sr64 as u32,
            frame_clock: clock.transport.frame_clock,
            playing: clock.is_playing,
            sink: Some(crate::live_events::CaptureSink {
                queue: &shared.captured,
                dropped: &dropouts.midi_capture_dropped,
            }),
        },
    };
    let shape = parallel::BlockShape {
        frames: clock.frame_count,
        out_channels,
        sample_rate,
        rendering,
    };
    let track_work_start = phase_times.as_ref().map(|_| std::time::Instant::now());
    match graph.plan(shared, tracks, routing_scratch, &shape) {
        Some((pool, k)) => {
            shared
                .graph_workers_peak
                .fetch_max(k as u32, Ordering::Relaxed);
            // A panicking task aborts the run; the caller panics like a serial
            // panic would, inside `render_in_blocks`' `catch_unwind`.
            if graph.run(pool, k, &ctx, order).is_err() {
                panic!("a track task panicked");
            }
            if let Some(phases) = phase_times.as_mut() {
                phases.graph_k = k as u8;
                phases.graph_late = pool.last_run_was_late();
                phases.graph_invited = pool.last_run_arrivals(&mut phases.graph_arrivals) as u8;
            }
        }
        None => {
            // Counted only while the graph is enabled: with it off every block
            // is serial and the number would say nothing.
            let enabled = shared.graph_cap.load(Ordering::Relaxed) > 0;
            if enabled {
                DropoutCounters::add(&dropouts.graph_serial_blocks, 1);
            }
            // The cause log wants every track's cost, Threads Off included.
            let measure = (phase_times.is_some() && !rendering)
                || (enabled && graph.measure_this_serial_block());
            let task = graph.caller();
            for &i in order.iter() {
                #[cfg(test)]
                let _timer = TrackTimer {
                    times: phase_times.as_mut(),
                    index: i,
                    start: std::time::Instant::now(),
                };
                if measure {
                    parallel::render_measured(i, &ctx, task);
                } else {
                    render_track(i, &ctx, task);
                }
            }
        }
    }

    if let (Some(start), Some(phases)) = (track_work_start, phase_times.as_mut()) {
        phases.track_work = start.elapsed().as_nanos() as u64;
    }

    // After every track: the stems and the direct-to-Master sum, in `order`,
    // from the tracks that rendered this block (a muted track's output is
    // not this block's).
    let through_master_stem = rendering
        .then(|| shared.render.through_master_stem())
        .flatten();
    for &i in order.iter() {
        let track = &tracks[i];
        if !track.output.is_current(*block_serial) {
            continue;
        }
        let Ok(out) = track.output.try_read_ignore_poison() else {
            DropoutCounters::add(&dropouts.graph_buffer_miss, 1);
            continue;
        };
        // A render's stem tap: post-fader and delay-compensated, after this
        // track's own inserts and before its routes.
        if rendering {
            shared.render.record_stem(track.id(), &out);
        }
        // A through-master stem pass: Master hears only that stem, at its
        // tap (the Master fader but no route gain), whatever the track
        // routes to; every other track stays out of Master.
        let into_master = match through_master_stem {
            Some(stem) => (track.id() == stem).then_some(1.0),
            None => direct_to_master[i].then_some(direct_to_master_gain[i]),
        };
        if let (Some(edge_gain), true) = (into_master, out.len() == output.len()) {
            for (frame, &master_g) in master_gain_curve.iter().enumerate() {
                let g = master_g * edge_gain;
                let base = frame * out_channels;
                for o in 0..out_channels {
                    output[base + o] += out[base + o] * g;
                }
            }
        }
    }
}

/// Everything a track's task reads that is shared and fixed for the block:
/// references and copies only, so tasks can later run on other threads.
struct GraphCtx<'a> {
    shared: &'a EngineShared,
    tracks: &'a [Arc<TrackHandle>],
    clock: &'a BlockClock,
    out_channels: usize,
    sample_rate: u32,
    /// `RoutingScratch::block_serial` of this block.
    block_serial: u64,
    /// Each track's place in the rendering order.
    pos: &'a [usize],
    out_edges: &'a [Vec<usize>],
    in_edges: &'a [Vec<(usize, f32)>],
    compensation: &'a [u32],
    sidechain_wait: &'a [u32],
    incoming_max_latency: &'a [u32],
    effective_latency: &'a [u32],
    /// What a delivered live event needs to be dated on the song's timeline.
    capture: crate::live_events::BlockCapture<'a>,
}

/// One track: instrument, live input, routed-in audio, inserts,
/// fader/pan, compensation, meters, then its block into its own `output`
/// for Master and the tracks it feeds to pull.
fn render_track(i: usize, ctx: &GraphCtx, task: &mut TaskScratch) {
    let GraphCtx {
        shared,
        tracks,
        clock,
        out_channels,
        sample_rate,
        capture,
        ..
    } = ctx;
    let (out_channels, sample_rate) = (*out_channels, *sample_rate);
    let dropouts = &shared.dropouts;
    let BlockClock {
        frame_count,
        live_timing,
        reset_generation,
        panic_generation,
        is_playing,
        tempo64,
        sr64,
        wrap_at,
        loop_start,
        effective_base,
        transport,
        seeked,
        tempo_rescale,
        rendering,
        stop_offset,
        ..
    } = **clock;
    let effective_latency = ctx.effective_latency;
    let track = &tracks[i];
    let TaskScratch {
        track: track_scratch,
        sidechain: sidechain_scratch,
        input: input_scratch,
        received,
        note_offs,
        note_ons,
    } = task;
    let block_len = track_scratch.len();
    let mut sidechain_lookup = |source_id: u64, scratch: &mut Vec<f32>| -> Option<u32> {
        copy_sidechain_tap(
            tracks,
            effective_latency,
            source_id,
            ctx.block_serial,
            block_len,
            scratch,
            &dropouts.graph_buffer_miss,
        )
    };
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
    // A pending panic, likewise for every track, muted or not; a busy
    // instrument or effect retries next block.
    if track.panic_applied.load(Ordering::Relaxed) != panic_generation {
        if let Ok(mut slot) = track.instrument.try_lock_audio() {
            if let Some(instrument) = slot.as_mut() {
                track.apply_panic(instrument.as_mut());
            }
            track
                .panic_applied
                .store(panic_generation, Ordering::Release);
        }
    }
    track.effects.apply_panic(panic_generation);
    if track.muted.load(Ordering::Relaxed)
        && !(rendering && shared.render.forces_unmuted(track.id()))
    {
        // Not processed, but its plugins still take pending params.
        track.deliver_pending_params();
        // A muted input's monitor is drained and dropped, not left to
        // fill: a full ring would read as lost audio, and unmuting
        // would start on stale input.
        if let Some(input) = track.input.current() {
            if let Some(capture) = input.as_ref() {
                capture.discard_monitor();
            }
        }
        // Its buffers keep last block's stamp, so no reader takes them.
        return;
    }
    track_scratch.fill(0.0);
    let frozen_mode = track.frozen_mode();
    // A frozen buffer takes the place of the strip up to its tap: the dry
    // one of the instrument and the input stage, the wet one of everything
    // up to the sidechain tap. Either way it lands in `track_scratch` now.
    if frozen_mode != FROZEN_NONE {
        let played = match track.frozen.current() {
            Some(frozen) => frozen.as_ref().as_ref().is_some_and(|frozen| {
                frozen.copy_block(
                    effective_base,
                    loop_start,
                    wrap_at,
                    track_scratch,
                    out_channels,
                );
                true
            }),
            None => false,
        };
        if played {
            track.frozen_blocks_played.fetch_add(1, Ordering::Relaxed);
        }
    }

    // Instruments render regardless of transport so live input can be
    // monitored while stopped. Pan and fader apply further down, once.
    //
    // The notes an instrument is sent (live keys first, then the
    // clips') also go into the track's note log while an effect takes
    // this track as its MIDI source; `RecordingSink` is the instrument
    // to the scheduler and writes the log on the way through. Without
    // an instrument, or with its lock missed, the clips' notes still
    // reach the log, so a receiver follows the song.
    let mut log = if track.note_listeners() > 0 {
        let mut log = track.note_out.try_open();
        match log.as_mut() {
            Some(log) => log.clear(),
            None => DropoutCounters::add(&dropouts.graph_buffer_miss, 1),
        }
        log
    } else {
        None
    };
    // Set when the instrument comes back from a freeze: its sounding notes are chased again.
    let resumed = std::cell::Cell::new(false);
    let mut feed_notes = |instrument: &mut dyn Instrument, live: bool| {
        // Live input first (a held key, the test-note
        // button, a clip preview), regardless of transport; none
        // reaches a render.
        if rendering {
            track.live_events.discard_all();
        } else if live {
            track.drain_live_events(instrument, &live_timing, capture);
        }
        // Piano-roll playback, sample-accurate:
        // every onset and note-off inside this block reaches
        // the instrument with its own frame offset
        // (`Instrument::note_on_at`/`note_off_at`).
        if is_playing {
            let rechase = seeked || resumed.take();
            schedule_block(
                track,
                instrument,
                note_offs,
                note_ons,
                effective_base as i64,
                frame_count,
                wrap_at,
                loop_start as i64,
                rechase,
                stop_offset,
                tempo64,
                sr64,
            );
        }
    };
    let missed = match track.instrument.try_lock_audio() {
        Ok(mut slot) if frozen_mode != FROZEN_NONE => {
            // Not rendered, but it gets what a muted track's does: pending
            // parameters, its live events dropped. The clips' notes still
            // reach the log, so a MIDI route from this track follows the song.
            track.live_events.discard_all();
            if let Some(instrument) = slot.as_mut() {
                instrument.deliver_pending_params();
            }
            track.instrument_skipped.store(true, Ordering::Relaxed);
            if let Some(log) = log.as_deref_mut() {
                let mut sink = RecordingSink::new(None, log);
                feed_notes(&mut sink, false);
                DropoutCounters::add(&dropouts.midi_events_dropped, sink.dropped);
                note_log::sort_by_offset(log);
            }
            false
        }
        Ok(mut slot) => {
            // Back from a freeze: the instrument sat out blocks, so it starts
            // clean and the clips' sounding notes are chased again.
            if track.instrument_skipped.swap(false, Ordering::Relaxed) {
                if let Some(instrument) = slot.as_mut() {
                    track.apply_reset(instrument.as_mut());
                }
                resumed.set(true);
            }
            match (slot.as_mut(), log.as_deref_mut()) {
                (Some(instrument), None) => feed_notes(instrument.as_mut(), true),
                (instrument, Some(log)) => {
                    let mut sink = RecordingSink::new(
                        instrument.map(|i| i.as_mut() as &mut dyn Instrument),
                        log,
                    );
                    feed_notes(&mut sink, true);
                    DropoutCounters::add(&dropouts.midi_events_dropped, sink.dropped);
                    note_log::sort_by_offset(log);
                }
                (None, None) => {}
            }
            if let Some(instrument) = slot.as_mut() {
                let render_start = std::time::Instant::now();
                // Unity here: the input stage's gain and pan ramp below,
                // over the instrument and the live input together.
                instrument.render(
                    track_scratch,
                    out_channels,
                    sample_rate,
                    1.0,
                    1.0,
                    &transport,
                );
                DropoutCounters::add(
                    &dropouts.midi_events_dropped,
                    instrument.take_dropped_events().min(u64::from(u32::MAX)) as u32,
                );
                let budget_secs = frame_count as f64 / sample_rate.max(1) as f64;
                if budget_secs > 0.0 {
                    track.instrument_cpu_load.fetch_max(
                        (render_start.elapsed().as_secs_f64() / budget_secs * 100.0) as f32,
                    );
                }
            }
            false
        }
        Err(_) => true,
    };
    if missed {
        DropoutCounters::add(&dropouts.lost_instrument_lock, 1);
        // The live keys stay queued for the instrument; the clips'
        // notes reach the log through no instrument.
        if let Some(log) = log.as_deref_mut() {
            let mut sink = RecordingSink::new(None, log);
            feed_notes(&mut sink, false);
            DropoutCounters::add(&dropouts.midi_events_dropped, sink.dropped);
            note_log::sort_by_offset(log);
        }
    }
    if log.is_some() {
        drop(log);
        track.note_out.mark(ctx.block_serial);
    }

    // The track's clips, played by the engine: song time from the block's wrap
    // plan, never from `playhead_samples`. Added under the live input below.
    match track.clip_schedule.current() {
        Some(schedule) if is_playing && frozen_mode == FROZEN_NONE => clip_player::play_block(
            &schedule,
            sample_rate,
            &track.clip_player,
            &BlockTiming {
                base: effective_base,
                loop_start,
                wrap_at,
                stop_offset,
                tempo64,
                sr64,
                rescaled: tempo_rescale.is_some(),
            },
            track_scratch,
            out_channels,
        ),
        _ => track.clip_player.stand_down(),
    }

    // Live external input (a bound Recording track, `plans/
    // 20260919.AudioInput.md`): mixed in on top of
    // whatever the track already rendered above, through
    // the same input stage below.
    // `try_lock` only, like every other per-block read here: a
    // miss is silence for this block, never a stall.
    if frozen_mode != FROZEN_NONE {
        // The file has the input baked in: whatever it monitors is dropped.
        if let Some(input) = track.input.current() {
            if let Some(capture) = input.as_ref() {
                capture.discard_monitor();
            }
        }
    } else if out_channels >= 2 {
        if let Some(input) = track.input.current() {
            // A render hears no live input: drained, as on a muted track.
            if let (Some(capture), true) = (input.as_ref(), rendering) {
                capture.discard_monitor();
            } else if let Some(capture) = input.as_ref() {
                let frames = track_scratch.len() / out_channels;
                if input_scratch.len() < frames * 2 {
                    input_scratch.resize(frames * 2, 0.0);
                }
                let popped = capture.pop_monitor_stereo(&mut input_scratch[..frames * 2]);
                for f in 0..popped {
                    track_scratch[f * out_channels] += input_scratch[f * 2];
                    track_scratch[f * out_channels + 1] += input_scratch[f * 2 + 1];
                }
            }
        }
    }

    // The input stage: Input gain and Input pan, ramped like the
    // fader, on this track's own signal only (routed-in audio joins
    // after).
    let (in_l, in_r) = input_stage_gains(
        track.input_gain_control.value.get(),
        track.input_pan_control.value.get(),
    );
    if frozen_mode != FROZEN_NONE {
        // Baked into the file.
    } else if out_channels >= 2 {
        let ended_l = ramp_gain(
            track_scratch,
            0,
            out_channels,
            load_f32(&track.last_input_gain_l_bits),
            in_l,
        );
        let ended_r = ramp_gain(
            track_scratch,
            1,
            out_channels,
            load_f32(&track.last_input_gain_r_bits),
            in_r,
        );
        store_f32(&track.last_input_gain_l_bits, ended_l);
        store_f32(&track.last_input_gain_r_bits, ended_r);
    } else {
        // Mono out has no pan, as the fader's own mono path.
        let gain = track.input_gain_control.value.get() / 100.0;
        let ended = ramp_gain(
            track_scratch,
            0,
            1,
            load_f32(&track.last_input_gain_l_bits),
            gain,
        );
        store_f32(&track.last_input_gain_l_bits, ended);
    }

    // A track render's dry tap: this track's own signal, before the routes.
    if rendering && frozen_mode != FROZEN_WET {
        shared.render.record_tap(
            track.id(),
            render::TapPoint::Dry,
            track_scratch,
            track.instrument_latency_in_use(),
        );
    }

    let wet_frozen = frozen_mode == FROZEN_WET;
    let input_late = if wet_frozen {
        0
    } else {
        track
            .instrument_latency_in_use()
            .saturating_add(ctx.incoming_max_latency[i])
            .saturating_add(ctx.sidechain_wait[i])
    };
    if wet_frozen {
        // The file has the routed-in audio and the chain in it.
        track.effects.skip_frozen_block();
    } else {
        // Pull what upstream tracks routed here, scaled by each edge's gain, in
        // the order they render: a source muted this block wrote nothing, and
        // one placed after this track (a routing cycle) has not rendered yet.
        // The fold runs even with no sources: `x + 0.0` turns -0.0 into +0.0.
        received.clear();
        received.resize(track_scratch.len(), 0.0);
        for &(src, g) in ctx.in_edges[i].iter() {
            let source = &tracks[src];
            if ctx.pos[src] >= ctx.pos[i] || !source.output.is_current(ctx.block_serial) {
                continue;
            }
            match source.output.try_read_ignore_poison() {
                Ok(out) => {
                    if out.len() == received.len() {
                        for (d, s) in received.iter_mut().zip(out.iter()) {
                            *d += *s * g;
                        }
                    }
                }
                Err(_) => DropoutCounters::add(&dropouts.graph_buffer_miss, 1),
            }
        }
        for (d, s) in track_scratch.iter_mut().zip(received.iter()) {
            *d += *s;
        }

        // Insert effects run on the combined signal — post-gain,
        // pre-mix — before it's forwarded onward.
        // A slower sidechain source: the whole input waits for it.
        if ctx.sidechain_wait[i] > 0 {
            if let Ok(mut wait) = track.sidechain_wait.try_lock_ignore_poison() {
                wait.process(track_scratch, out_channels, ctx.sidechain_wait[i] as usize);
            }
        }
        // The notes a slot takes from another track: only from a track
        // that routes to this one (the rope is the route), is not muted
        // and is listened to.
        let routed_here = ctx.out_edges;
        let mut note_lookup = |source_id: u64, scratch: &mut Vec<crate::note_log::TapEvent>| {
            let Some(src) = tracks.iter().position(|t| t.id() == source_id) else {
                return false;
            };
            routed_here[src].contains(&i)
                && copy_note_log(
                    &tracks[src],
                    ctx.block_serial,
                    scratch,
                    &dropouts.graph_buffer_miss,
                )
        };
        let missed = track.effects.process_with_notes(
            track_scratch,
            out_channels,
            sample_rate,
            &transport,
            effective_base,
            crate::effects::InputLateness {
                frames: input_late,
                frames_since_wrap: ctx.clock.frames_since_wrap,
            },
            sidechain_scratch,
            &mut sidechain_lookup,
            &mut crate::effects::NoteTaps {
                lookup: &mut note_lookup,
                dropped: &dropouts.midi_events_dropped,
                epoch: reset_generation.wrapping_add(panic_generation),
                seeked,
            },
        );
        DropoutCounters::add(&dropouts.lost_effect_lock, missed);
    }

    // A track render's wet tap: after the chain, before compensation and
    // the fader, as late as the chain's input plus the chain itself.
    if rendering {
        shared.render.record_tap(
            track.id(),
            render::TapPoint::Wet,
            track_scratch,
            if wet_frozen {
                0
            } else {
                input_late.saturating_add(track.effects.total_latency_samples())
            },
        );
    }

    // Publish the post-effects, pre-fader signal for sidechain
    // consumers.
    let published = track.sidechain_tap.write(ctx.block_serial, |tap| {
        if tap.len() != track_scratch.len() {
            tap.resize(track_scratch.len(), 0.0);
        }
        tap.copy_from_slice(track_scratch);
    });
    if !published {
        DropoutCounters::add(&dropouts.graph_buffer_miss, 1);
    }

    // Fader/pan, applied once to the whole strip, ramped (see
    // `ramp_gain`).
    let out_gain = track.volume_control.value.get() / 100.0;
    if out_channels >= 2 {
        let (pan_l, pan_r) = pan_law(track.pan_control.value.get() / 100.0);
        let gain_l = out_gain * pan_l;
        let gain_r = out_gain * pan_r;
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
    // `ctx.compensation[i]` so it lines up with the slowest path.
    // `read_int(1)` is the sample just written, so `n + 1` delays by
    // exactly `n`; a longer delay clamps to the line's capacity.
    if out_channels >= 2 {
        if let (Ok(mut delay_l), Ok(mut delay_r)) = (
            track.compensation_delay_l.try_lock_ignore_poison(),
            track.compensation_delay_r.try_lock_ignore_poison(),
        ) {
            let comp = (ctx.compensation[i] as usize).saturating_add(1);
            for frame in 0..(track_scratch.len() / out_channels) {
                let base = frame * out_channels;
                delay_l.write(track_scratch[base]);
                delay_r.write(track_scratch[base + 1]);
                track_scratch[base] = delay_l.read_int(comp);
                track_scratch[base + 1] = delay_r.read_int(comp);
            }
        }
    }

    // This track's final block, for the tracks it feeds and for Master.
    let published = track.output.write(ctx.block_serial, |out| {
        if out.len() != track_scratch.len() {
            out.resize(track_scratch.len(), 0.0);
        }
        out.copy_from_slice(track_scratch);
    });
    if !published {
        DropoutCounters::add(&dropouts.graph_buffer_miss, 1);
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
}

/// The master stage: inserts, pan, the oversampled hard clip, and the
/// master meters.
fn render_master(
    shared: &EngineShared,
    tracks: &[Arc<TrackHandle>],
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
        graph,
        routing: routing_scratch,
        metronome,
        a_weighting: master_a_weighting,
        k_weighting: master_k_weighting,
        oversamplers,
        ..
    } = scratch;
    let sidechain_scratch = &mut graph.caller().sidechain;
    let master_a_weighting: &mut [crate::metering::AWeighting] = master_a_weighting;
    let master_k_weighting: &mut [crate::metering::KWeighting] = master_k_weighting;
    let oversamplers: &mut [crate::oversampling::ChannelOversampler] = oversamplers;
    let BlockClock {
        frame_count,
        effective_base,
        transport,
        panic_generation,
        ..
    } = *clock;
    master_effects.apply_panic(panic_generation);
    // Master inserts, on the summed mix; a slot's sidechain source is any
    // track, whose tap this block is already current.
    // The Master's input is as late as the latest path into it. A source
    // later than that is not waited for (nothing downstream needs the
    // alignment more than the mix does); the chain counts it.
    let effective_latency = &routing_scratch.effective_latency;
    let to_master = &routing_scratch.direct_to_master;
    let block_len = output.len();
    let mut note_lookup = |source_id: u64, scratch: &mut Vec<crate::note_log::TapEvent>| {
        let Some(src) = tracks.iter().position(|t| t.id() == source_id) else {
            return false;
        };
        to_master.get(src).copied().unwrap_or(false)
            && copy_note_log(
                &tracks[src],
                routing_scratch.block_serial,
                scratch,
                &dropouts.graph_buffer_miss,
            )
    };
    let missed = master_effects.process_with_notes(
        output,
        out_channels,
        sample_rate,
        &transport,
        effective_base,
        crate::effects::InputLateness {
            frames: shared.master_path_latency.load(Ordering::Relaxed),
            frames_since_wrap: clock.frames_since_wrap,
        },
        sidechain_scratch,
        &mut |source_id, scratch| {
            copy_sidechain_tap(
                tracks,
                effective_latency,
                source_id,
                routing_scratch.block_serial,
                block_len,
                scratch,
                &dropouts.graph_buffer_miss,
            )
        },
        &mut crate::effects::NoteTaps {
            lookup: &mut note_lookup,
            dropped: &dropouts.midi_events_dropped,
            epoch: clock.reset_generation.wrapping_add(clock.panic_generation),
            seeked: clock.seeked,
        },
    );
    DropoutCounters::add(&dropouts.lost_effect_lock, missed);

    // The metronome: after the chain, before the pan and the clip. Not in an
    // export.
    if !clock.rendering {
        render_metronome(shared, metronome, output, out_channels, sample_rate, clock);
    }

    // Master pan, ramped (see `ramp_gain`).
    if out_channels >= 2 {
        let master_pan = (master_pan.get() / 100.0).clamp(0.0, 1.0);
        let (mpan_l, mpan_r) = master_balance(master_pan);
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

// Decoding lives in `crates/audio_decode`, shared with the Sampler and
// Drum Kit plugins.
pub(crate) use audio_decode::{
    decode_audio_file, decode_audio_file_cancellable, AudioFileDecoder, DECODE_CANCELLED,
};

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
    load_resampled(path, target_sample_rate, cancel).map(|(buffer, _)| buffer)
}

/// `load_audio_file_resampled` for a load the user asked for: the NaN or
/// infinite samples decoding replaced with silence go into `warnings`.
pub(crate) fn load_audio_file_resampled_reporting(
    path: &Path,
    target_sample_rate: u32,
    warnings: &mut crate::load_safety::LoadWarnings,
) -> Result<Arc<AudioBuffer>, String> {
    let (buffer, non_finite) = load_resampled(path, target_sample_rate, None)?;
    if non_finite > 0 {
        warnings.push(format!(
            "{non_finite} invalid (NaN or infinite) samples play as silence"
        ));
    }
    Ok(buffer)
}

/// The loaded buffer plus the count of non-finite samples decoding
/// replaced.
fn load_resampled(
    path: &Path,
    target_sample_rate: u32,
    cancel: Option<&AtomicBool>,
) -> Result<(Arc<AudioBuffer>, u64), String> {
    let decoded = decode_audio_file_cancellable(path, cancel)?;
    let (stereo_src, src_rate) = (decoded.samples, decoded.sample_rate);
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
    let buffer = Arc::new(AudioBuffer {
        samples: resampled,
        frames,
    });
    Ok((buffer, decoded.non_finite_samples))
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
    fn a_user_load_reports_non_finite_samples_played_as_silence() {
        let path = std::env::temp_dir().join(format!(
            "slimphonic_test_non_finite_{}.wav",
            std::process::id()
        ));
        let interleaved = [0.5, f32::NAN, f32::INFINITY, -0.5];
        wav_writer::write_wav_f32(&path, 2, 44100, &interleaved).unwrap();
        let mut warnings = crate::load_safety::LoadWarnings::default();
        let buffer = load_audio_file_resampled_reporting(&path, 44100, &mut warnings).unwrap();
        assert_eq!(buffer.samples, [0.5, 0.0, 0.0, -0.5]);
        let message = warnings.into_status_message("Loaded x").unwrap();
        assert!(message.contains("2 invalid"), "{message}");
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn write_wav_f32_round_trips_through_decode_audio_file() {
        let path = std::env::temp_dir().join(format!(
            "slimphonic_test_write_wav_{}.wav",
            std::process::id()
        ));
        let interleaved: Vec<f32> = vec![0.0, 0.0, 0.5, -0.5, -1.0, 1.0, 0.25, -0.25];
        wav_writer::write_wav_f32(&path, 2, 44100, &interleaved).expect("write_wav_f32 failed");

        let decoded = decode_audio_file(&path).expect("decode_audio_file failed to read it back");
        let (decoded, sample_rate) = (decoded.samples, decoded.sample_rate);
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
