use crate::atomic_value::AtomicF32;
use crate::audio_backend::auto::BackendPolicy;
use crate::audio_backend::{
    AudioBackend, AudioStream, BackendId, DuplexBlock, ExtraOutputs, FrameClock, FrameTiming,
    Process, StreamCallbacks, StreamEvents, StreamFormat, StreamRequest,
};
use crate::lock::{AudioMutex, LockIgnorePoison, RwLockIgnorePoison};
use crate::published::Published;
use crate::take_timing::{PassStampCell, TransportStampCell, TransportStamps};
use crate::tempo_map::{SongClock, TempoMap};
use crate::time_signature::TimeSignature;
use std::path::Path;
use std::sync::atomic::{
    AtomicBool, AtomicI64, AtomicU16, AtomicU32, AtomicU64, AtomicU8, Ordering,
};
use std::sync::{Arc, Mutex, RwLock};

use crate::effects::EffectChain;
use crate::instrument::Instrument;
use crate::note_log::{self, RecordingSink};

mod ab_stage;
mod automation;
mod block_clock;
mod clip_player;
pub(crate) mod cost_log;
mod dropouts;
mod frozen;
mod hardware_bus;
mod import_resample;
mod latency_compensation;
pub(crate) mod latency_line;
mod metronome;
mod midi_stage;
mod parallel;
pub(crate) use parallel::{graph_cap, graph_need};
mod preview;
mod render;
mod routing;
mod schedule;
mod scratch;
pub(crate) mod stereo_delay;
#[cfg(test)]
pub(crate) mod test_signal;
mod track_graph;
mod track_handle;
mod track_mix;
mod track_render;
mod wrap_split;

use automation::*;
use block_clock::*;
pub(crate) use clip_player::{render_clips, Start};
use clip_player::{BlockTiming, PlayerState};
pub use clip_player::{ClipSchedule, ScheduledClip, Swap};
pub use dropouts::*;
pub use frozen::FrozenAudio;
use hardware_bus::HardwareBlock;
pub use import_resample::*;
use latency_compensation::*;
use metronome::*;
pub use preview::*;
pub use render::*;
use routing::*;
pub use schedule::*;
use scratch::*;
use track_graph::StagedRoutes;
pub use track_graph::{GraphRoutes, TrackGraph};
pub use track_handle::*;
use track_mix::*;
#[allow(unused_imports)]
pub use track_render::*;

/// Default/minimum loop length in bars; a song with nothing placed past
/// here still loops over a sensible span (see `set_song_end_beats`).
pub const TIMELINE_BARS: u32 = 8;

/// `TIMELINE_BARS` true bars of `meter`, in engine beats (quarters).
pub fn total_beats(meter: TimeSignature) -> f32 {
    TIMELINE_BARS as f32 * meter.bar_beats()
}

/// Every rate the Settings dialog can offer (a backend lists those its
/// device supports, `audio_backend::known_rates_in_ranges`), high to low.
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
    /// `frames` frames, followed in a clip's buffer by the same frames backwards
    /// (`sample_asset::with_mirror`; not for a sample too long to reverse).
    pub samples: Vec<f32>,
    pub frames: usize,
}

impl AudioBuffer {
    /// The frames a clip plays: forward, or backwards from the mirror. A buffer without a
    /// mirror only plays forward.
    #[inline]
    pub fn played(&self, reversed: bool) -> &[f32] {
        let len = self.frames.min(self.samples.len() / 2) * 2;
        let from = if reversed && self.samples.len() >= len * 2 {
            len
        } else {
            0
        };
        &self.samples[from..from + len]
    }
}

/// `pending_seek`'s "no seek pending": a NaN bit pattern, never a posted
/// beat position.
const NO_SEEK: u64 = u64::MAX;

/// `pending_anchor_ns`'s "no anchor": `live_events::now_ns` never reaches it.
const NO_ANCHOR: u64 = u64::MAX;

/// An anchored start older than this is a stale stamp, not lost time: the
/// seek lands on its position as a plain one does.
const MAX_ANCHOR_AGE_NS: i64 = 2_000_000_000;

/// How far ahead an anchored start may be and still be waited for, unless its caller says
/// (`seek_anchored_within`): an anchor further off than this is applied at once.
pub(crate) const MAX_ANCHOR_AHEAD_NS: i64 = 2_000_000_000;

/// What `AudioEngine::reconnect_outputs` did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reconnected {
    /// The outputs are linked to `to` again (JACK).
    Relinked { to: String },
    /// The stream was recreated (a backend whose output is a device).
    Rebuilt,
}

/// What the parallel graph's workers can know about the callback's priority.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkerPriority {
    /// The backend's workers use the role constants (cpal).
    RoleConstants,
    /// The backend's callback has not settled yet: the graph stays serial.
    Pending,
    /// The callback settled real-time at this priority; the workers match it exactly.
    Known(u32),
    /// The callback settled and is not real-time: the graph stays serial.
    NotRealtime,
}

impl WorkerPriority {
    /// Whether the graph may run workers at all.
    pub fn allows_graph(self) -> bool {
        !matches!(self, Self::Pending | Self::NotRealtime)
    }
}

/// What `AudioEngine::heard_beats_at` reads: where the song is and how far it has played.
#[derive(Clone, Copy, Debug)]
pub(crate) struct HeardBeats {
    pub(crate) song: f64,
    pub(crate) played: f64,
}

pub struct AudioEngine {
    /// The platform audio API (`audio_backend`) every stream opens on.
    backend: Box<dyn AudioBackend>,
    /// The name of the one `buffer_size_frames` was asked of.
    stream_backend: &'static str,
    /// Seconds spent opening streams since the watchdog last took them: a slow open is no stall.
    pub open_secs: f64,
    /// The hardware outputs last asked for, asked of every stream the engine opens after
    /// (a stream of another backend starts with none).
    extra_outputs: Vec<crate::audio_backend::ExtraOutput>,
    /// `None` only while `set_sample_rate` re-activates the plugins, or
    /// after a failed rebuild.
    stream: Option<Box<dyn AudioStream>>,
    pub sample_rate: u32,
    /// The rate every plugin was last activated at (`reactivate_plugins`);
    /// a stream granted another rate re-activates them (`rebuild_stream`).
    plugin_rate: u32,
    /// The rates the device offers, refreshed on every stream
    /// rebuild — the Settings dialog offers only these.
    sample_rates: Vec<u32>,
    /// The server dictates the rate: the popup shows it read-only.
    rate_fixed: bool,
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
    /// The serial of the block the callback is running (`RoutingScratch::block_serial`):
    /// one writer, the callback, and never reset, so a stamp from before a stream rebuild
    /// or a render can never match a later block. `EngineProcess::new` seeds the next
    /// stream's serial from it; the GUI reads it for the heard values it shows.
    pub(crate) block_serial: AtomicU64,
    playhead_samples: AtomicU64,
    /// The song's tempo map, flat in this unit: the GUI compiles it from the start tempo and
    /// publishes it on change (`publish_tempo`), `mix_callback` installs it before anything
    /// reads it. The tempo and the map can never tear: the tempo only travels inside it.
    tempo_map: Published<TempoMap>,
    /// The beat `playhead_samples` is at, `f64` bits, stored by the callback at the end of every
    /// block: the GUI's playhead beat and the beat a map install keeps (`begin_block`).
    playhead_beat_bits: AtomicU64,
    time_sig_num: AtomicU32,
    time_sig_den: AtomicU32,
    /// The song's end in beats (its content rounded up to a bar), pushed
    /// by the GUI every frame: where playback wraps when the playhead is
    /// at or past the loop range's end (see `schedule::wrap_plan`).
    song_end_beats: AtomicF32,
    /// The loop range the GUI pushes every frame, `(0, 0)` without one (the
    /// whole song): playback wraps to its start.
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
    /// Master peak level in dBFS, read at the meter point before the hard clip (combined,
    /// every channel) -- feeds the loudness chart.
    master_level_dbfs: AtomicF32,
    /// The loudest linear master peak (before the hard clip, every channel) since the GUI last took
    /// it (`take_master_peak_hold_dbfs`): `master_level_dbfs` holds only the latest block, so
    /// a reader with fewer frames than blocks would miss the loud ones.
    master_peak_hold: AtomicF32,
    /// Which blocks the hold counts: `[from, until)` in frames played since the latest Play
    /// (`set_master_peak_span`), so a reader measures a span of audio, not of its own frames.
    /// `until == 0` counts every block, playing or not.
    master_peak_span: [AtomicU64; 2],
    /// Master peak level in dBFS, post hard-clip, split by channel --
    /// feeds the Mixer's Master Pan (left) and Gain (right) VU discs, the
    /// same treatment `TrackHandle::level_l_dbfs_bits` gives every track.
    master_level_l_dbfs: AtomicF32,
    master_level_r_dbfs: AtomicF32,
    /// Master short-term LUFS (the last 3 s) and dB(A) over the last 400 ms, read at the same point.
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
    /// With a pending seek: when (`live_events::now_ns`) the seek's position should have been
    /// heard, `NO_ANCHOR` for a plain seek. The callback advances the playhead by what is
    /// already late by the time its block is heard (`begin_block`).
    pending_anchor_ns: AtomicU64,
    /// The pending anchor's own limit on how far ahead it is waited for.
    pending_anchor_ahead_ns: AtomicI64,
    /// The engine's monotonic block/frame clock, advanced once per
    /// backend callback and kept across stream rebuilds. Its block count
    /// is the callback's heartbeat: the GUI watchdog rebuilds the stream
    /// if it stops moving (an unrecovered ALSA underrun, observed live).
    frame_clock: Arc<FrameClock>,
    /// When the output's frames are heard on the wall clock, observed once
    /// per backend block (see `FrameTiming`); takes map it onto each
    /// capture device's frames (`take_timing`).
    output_timing: FrameTiming,
    /// The output latency the last block reported, in ns: a capture on the output's clock
    /// (`InputClock::output_clock`) maps takes through it. One relaxed store per block.
    output_latency_ns: AtomicU64,
    /// The song position each block renders and where playback last
    /// started and stopped, in output frames, for frame-exact take starts
    /// and stops (`take_timing`). Written by the callback only.
    transport_stamps: TransportStampCell,
    /// Where the transport wrapped while an audio take ran. Written by the callback only.
    pass_stamps: PassStampCell,
    /// Whether the previous block ran with an audio take: its rise resets `pass_stamps`. Here,
    /// not in the stream's scratch, so a rebuild in the middle of a take keeps the stamps.
    /// Accepted edge: a take that ends and a new one that starts while no callback runs (a
    /// rebuild between them) keeps the old stamps. Written by the callback only.
    was_audio_take: AtomicBool,
    /// `transport_stamps`' play-start count when the GUI last started the
    /// transport: the start a take armed with it waits for.
    play_request_base: AtomicU64,
    /// An audio take is running (written by the GUI's `update_recording`,
    /// read once per block into the plugins' transport as `IS_RECORDING`).
    /// The transport wraps only at a loop range the recording started inside
    /// (`schedule::no_wrap`).
    audio_take: AtomicBool,
    /// A MIDI take is running.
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
    /// Written by the GUI only: a count-in was started and not cancelled since. The callback
    /// can set `count_in_finished` just after a cancel (inside the count-in's last block), so
    /// `take_count_in_finished` honours that flag only while this one stands.
    count_in_wanted: AtomicBool,
    /// Set by the callback after `REBUILD_AFTER_CONSECUTIVE_PANICS`
    /// panicking blocks in a row; the GUI watchdog rebuilds the stream
    /// (`take_needs_rebuild`), which recreates all of the callback's state.
    needs_rebuild: AtomicBool,
    /// Why a backend (not the panic loop) set `needs_rebuild`.
    rebuild_reason: crate::audio_backend::RebuildReason,
    /// The newest stream error's message, for the GUI's log line (`take_stream_error_message`).
    last_stream_error: crate::audio_backend::RebuildReason,
    /// Set by a backend when the output latency changed; the callback
    /// restarts the timing fit instead of fitting the step as drift.
    timing_restart: AtomicBool,
    /// The server is freewheeling (JACK): the callback feeds no timing observation, and the
    /// fit restarts when it ends. The output latency stays the port's reported range; nothing
    /// is added for it (J0 finding 13).
    freewheeling: AtomicBool,
    /// Ableton Link's audio half: one tick per callback while a session is installed.
    pub(crate) link: crate::link_sync::LinkAudio,
    /// "Send MIDI clock": when set, the callback queues each block's
    /// clock messages here for `midi_sync`'s sender thread.
    midi_clock_out: Arc<crate::midi_sync::clock_out::ClockOutQueue>,
    midi_clock_out_enabled: AtomicBool,
    /// False while a Listen plays: the song plays locally, so no clock message leaves.
    clock_out_shared: AtomicBool,
    /// Nanoseconds added to each clock message's due time (the Send offset); signed.
    midi_clock_out_offset_ns: AtomicI64,
    /// Off for playback; see `render.rs`.
    render: RenderMode,
    /// Grid assist: the Top menu's grid division (steps per quarter) while the MIDI dialog's
    /// Grid assist is on, 0 while it is off. Written by the GUI when it changes
    /// (`publish_midi_notes`), read once per block into the live hold's rule (`GridHold`).
    grid_assist: AtomicU32,
    /// How late the latest path into Master is, in samples, as the last
    /// block's delay compensation worked it out: with the master chain's
    /// latency, what a render trims off its start.
    master_path_latency: AtomicU32,
    /// What is heard live: 0 the song, else the id of one Reference track played instead of it
    /// (`ab_stage`). Written by the GUI, never saved.
    ab_source: AtomicU64,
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

/// The tempo a new engine starts at.
const DEFAULT_BPM: f64 = 120.0;

/// `EngineShared::cpu_pressure` with no reading waiting: a NaN's bits.
const NO_PRESSURE: u32 = 0x7fc0_0000;

/// The engine's progress, master peak hold and dropout counters, readable from any thread: the
/// smoke run's guard ends the run from them when the window gets no frames.
#[derive(Clone)]
pub(crate) struct EngineWatch(Arc<EngineShared>);

impl EngineWatch {
    /// The callback's latest transport stamps (see `take_timing`).
    pub(crate) fn transport_stamps(&self) -> TransportStamps {
        self.0.transport_stamps.read()
    }

    /// The loudest master peak, dBFS, post hard-clip, of every block since the last call
    /// (`-inf` when none was louder than silence); the call empties the hold.
    pub(crate) fn take_master_peak_hold_dbfs(&self) -> f32 {
        self.0.take_master_peak_hold_dbfs()
    }

    pub(crate) fn dropouts(&self) -> &DropoutCounters {
        &self.0.dropouts
    }
}

impl EngineShared {
    /// GUI: the loudest master peak, dBFS, since the last call, emptying the hold.
    pub(crate) fn take_master_peak_hold_dbfs(&self) -> f32 {
        decibel::gain_to_db(self.master_peak_hold.swap(0.0))
    }

    /// GUI: publishes the flat map at `bpm` unless it is the one last published; a publish that
    /// is offered gets the next `map_generation`.
    #[cfg(test)]
    pub(crate) fn publish_tempo(&self, bpm: f32) {
        self.publish_map(TempoMap::flat(f64::from(bpm.max(1.0))));
    }

    /// GUI: [`Self::publish_tempo`] for any map (the tempo row's compile).
    pub(crate) fn publish_map(&self, mut fresh: TempoMap) {
        fresh.generation = self.map_generation() + 1;
        self.tempo_map.publish_if_changed(fresh, |a, b| a == b);
    }

    /// GUI: the generation of the map last published.
    pub(crate) fn map_generation(&self) -> u64 {
        self.tempo_map.with_published(|m| m.generation)
    }

    /// GUI: the start tempo of the map last published.
    pub(crate) fn published_start_bpm(&self) -> f64 {
        self.tempo_map.with_published(|m| m.start_bpm)
    }

    /// Callback: the CPU pressure reading the GUI left since the last call.
    fn take_cpu_pressure(&self) -> Option<f32> {
        let bits = self.cpu_pressure.swap(NO_PRESSURE, Ordering::Relaxed);
        (bits != NO_PRESSURE).then(|| f32::from_bits(bits))
    }

    /// A stopped transport at 120 bpm, 4/4, no tracks.
    fn new(oversampling_factor: u32) -> Self {
        Self {
            playing: AtomicBool::new(false),
            block_serial: AtomicU64::new(0),
            playhead_samples: AtomicU64::new(0),
            tempo_map: Published::new(TempoMap::flat(DEFAULT_BPM)),
            playhead_beat_bits: AtomicU64::new(0f64.to_bits()),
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
            master_peak_hold: AtomicF32::new(0.0),
            master_peak_span: [AtomicU64::new(0), AtomicU64::new(0)],
            master_level_l_dbfs: AtomicF32::new(f32::NEG_INFINITY),
            master_level_r_dbfs: AtomicF32::new(f32::NEG_INFINITY),
            master_level_lufs: AtomicF32::new(f32::NEG_INFINITY),
            master_level_dba: AtomicF32::new(f32::NEG_INFINITY),
            tracks: Published::new(TrackGraph::default()),
            master_effects: Arc::new(EffectChain::new()),
            automation_tracks: Published::new(Vec::new()),
            midi_automation: Published::new(Vec::new()),
            pending_seek: AtomicU64::new(NO_SEEK),
            pending_anchor_ns: AtomicU64::new(NO_ANCHOR),
            pending_anchor_ahead_ns: AtomicI64::new(MAX_ANCHOR_AHEAD_NS),
            frame_clock: Arc::new(FrameClock::default()),
            output_timing: FrameTiming::default(),
            output_latency_ns: AtomicU64::new(0),
            transport_stamps: TransportStampCell::default(),
            pass_stamps: PassStampCell::default(),
            was_audio_take: AtomicBool::new(false),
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
            count_in_wanted: AtomicBool::new(false),
            needs_rebuild: AtomicBool::new(false),
            rebuild_reason: Default::default(),
            last_stream_error: Default::default(),
            timing_restart: AtomicBool::new(false),
            freewheeling: AtomicBool::new(false),
            link: Default::default(),
            midi_clock_out: Arc::new(crate::midi_sync::clock_out::ClockOutQueue::new()),
            midi_clock_out_enabled: AtomicBool::new(false),
            clock_out_shared: AtomicBool::new(true),
            midi_clock_out_offset_ns: AtomicI64::new(0),
            render: RenderMode::new(),
            grid_assist: AtomicU32::new(0),
            master_path_latency: AtomicU32::new(0),
            ab_source: AtomicU64::new(0),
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
        self.pending_anchor_ns.store(NO_ANCHOR, Ordering::Relaxed);
        self.store_seek(beats);
    }

    /// `post_seek` for a position that should be heard at `at_ns`: the anchor is stored first,
    /// so a callback that takes the seek finds it.
    fn post_seek_anchored(&self, beats: f64, at_ns: u64, max_ahead_ns: i64) {
        self.pending_anchor_ahead_ns
            .store(max_ahead_ns, Ordering::Relaxed);
        self.pending_anchor_ns
            .store(at_ns.min(NO_ANCHOR - 1), Ordering::Relaxed);
        self.store_seek(beats);
    }

    fn store_seek(&self, beats: f64) {
        self.pending_seek
            .store(beats.max(0.0).to_bits(), Ordering::Relaxed);
    }

    fn cancel_count_in(&self) {
        self.count_in_target_samples.store(0, Ordering::Relaxed);
        self.count_in_elapsed_samples.store(0, Ordering::Relaxed);
        self.count_in_finished.store(false, Ordering::Relaxed);
        self.count_in_wanted.store(false, Ordering::Relaxed);
    }

    /// Stops the transport and puts the playhead on `beats`, resetting
    /// every instrument (`AudioEngine::stop_at`).
    fn stop_transport_at(&self, beats: f64) {
        self.playing.store(false, Ordering::Relaxed);
        // A count-in in progress (metronome-on Play, not yet actually
        // playing) is cancelled the same way -- see `start_count_in`.
        self.cancel_count_in();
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
        Self::with_backend(crate::audio_backend::default_backend()?)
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
        let rates = device.rates.clone();
        let target_rate = device.preferred_rate;
        // The advertised range, not just the pick: a PipeWire "default"
        // device reports e.g. 1..384000 regardless of its real graph rate.
        eprintln!(
            "Audio device: {} ({}) — picked {target_rate}Hz (rates {rates:?})",
            device.name,
            backend.name()
        );

        let startup_buffer = backend.startup_buffer();
        let mut shared = EngineShared::new(default_oversampling_factor(target_rate));
        shared.cost_log = cost_log;
        let shared = Arc::new(shared);
        let mut engine = Self {
            stream_backend: backend.name(),
            open_secs: 0.0,
            backend,
            extra_outputs: Vec::new(),
            stream: None,
            sample_rate: target_rate,
            plugin_rate: target_rate,
            sample_rates: rates,
            rate_fixed: false,
            buffer_size_frames: startup_buffer,
            master_effects: shared.master_effects.clone(),
            shared,
            active_render: None,
        };
        engine.rebuild_stream(target_rate, engine.buffer_size_frames)?;
        Ok(engine)
    }

    /// Which backend runs and why.
    pub fn backend_report(&self) -> crate::audio_backend::auto::BackendReport {
        self.backend.report()
    }

    /// The backend running now; it changes when a fallback advances.
    pub fn backend_name(&self) -> String {
        self.backend.name().to_string()
    }

    /// The output device the backend opens now (the first it lists), for the Status bar.
    pub fn output_device_name(&self) -> Option<String> {
        Some(self.backend.devices().ok()?.into_iter().next()?.name)
    }

    /// What the popup names as the sound's destination: the hardware the stream is linked to
    /// when the backend knows it, else the device the backend opens.
    pub fn output_hardware(&self) -> Option<String> {
        self.stream
            .as_ref()
            .and_then(|s| s.output_hardware())
            .or_else(|| self.output_device_name())
    }

    /// The destination by name alone (the welcome screen): of JACK's "<device>: <ports>"
    /// lines the first device, else the sound server's default sink, else the device the
    /// backend opens, as given.
    pub(crate) fn output_sound_name(&self) -> Option<String> {
        match self.stream.as_ref().and_then(|s| s.output_hardware()) {
            Some(linked) => linked
                .lines()
                .next()
                .map(|line| line.rsplit_once(": ").map_or(line, |(device, _)| device))
                .map(str::to_string),
            None => (self.stream.as_ref())
                .and_then(|s| s.default_sink_description())
                .or_else(|| self.output_device_name()),
        }
    }

    pub fn backend_policy(&self) -> crate::audio_backend::auto::BackendPolicy {
        self.backend.policy()
    }

    /// How many times a failed open moved the backend on to a later one.
    pub fn fallback_count(&self) -> u32 {
        self.backend.fallback_count()
    }

    /// Rebuilds the stream on the backend `policy` names. If that cannot open, the old
    /// policy is restored with a stream on it and the error returned.
    pub fn set_backend_policy(
        &mut self,
        policy: crate::audio_backend::auto::BackendPolicy,
    ) -> Result<(), String> {
        self.refuse_while_rendering()?;
        let old = self.backend.policy();
        let running = self.backend.name();
        self.backend.set_policy(policy)?;
        self.backend.follow_driver();
        if let Err(e) = self.rebuild_stream(self.sample_rate, self.buffer_size_frames) {
            let _ = self.backend.set_policy(old);
            // Under Auto the old policy alone would pick the order's first candidate.
            let _ = self.reopen(running, self.sample_rate, self.buffer_size_frames);
            return Err(e);
        }
        Ok(())
    }

    /// After a fallback under `Auto`: tries the preferred backend again.
    pub fn retry_backend(&mut self) -> Result<(), String> {
        self.refuse_while_rendering()?;
        self.backend.retry_preferred();
        self.rebuild_stream(self.sample_rate, self.buffer_size_frames)
    }

    /// The installed low-latency drivers, by name.
    pub fn drivers(&self) -> Vec<String> {
        self.backend.drivers()
    }

    pub fn picked_driver(&self) -> Option<String> {
        self.backend.picked_driver()
    }

    /// The driver the sound goes through now.
    pub fn running_driver(&self) -> Option<String> {
        let running = self.backend.name() == BackendId::Driver.name();
        running.then(|| self.backend.picked_driver()).flatten()
    }

    /// Why the picked driver was refused, while another backend plays in its place.
    fn driver_refusal(&self) -> Option<String> {
        self.backend.picked_driver()?;
        let attempts = self.backend.report().attempts;
        let of_driver = |(on, _): &(String, String)| on == BackendId::Driver.name();
        attempts.into_iter().rfind(of_driver).map(|(_, why)| why)
    }

    /// The Status line for a picked driver that was refused, while another backend plays.
    pub fn driver_fallback(&self) -> Option<String> {
        let why = self.driver_refusal()?;
        Some(format!("Fell back to {}: {why}", self.backend.name()))
    }

    /// Puts back the stream that played on the backend `on` before a refusal; else the Status
    /// line for what happened instead.
    fn reopen(&mut self, on: &'static str, rate: u32, frames: Option<u32>) -> Result<(), String> {
        self.backend.reselect(on);
        // The fallback's stream between them is no change of backend: `frames` holds.
        self.stream_backend = on;
        self.rebuild_stream(rate, frames)?;
        let fell_back = self.driver_fallback();
        let elsewhere = fell_back.filter(|_| self.backend.name() != on);
        elsewhere.map_or(Ok(()), Err)
    }

    /// Plays through the driver called `name` with buffers of `frames`, or through the system's
    /// own audio for no name. A driver that is refused leaves everything as it was; the error
    /// says why, and what plays.
    pub fn pick_driver(&mut self, name: Option<String>, frames: Option<u32>) -> Result<(), String> {
        self.refuse_while_rendering()?;
        let old_pick = self.backend.picked_driver();
        let (old_policy, running) = (self.backend.policy(), self.backend.name());
        let current = self.running_driver().unwrap_or_else(|| running.to_string());
        let (old_rate, old_frames) = (self.sample_rate, self.buffer_size_frames);
        self.backend.pick_driver(name);
        // The system's own audio pinned would leave the driver unheard.
        let mut policy = BackendPolicy::Only(BackendId::Driver.name());
        if old_policy != policy {
            policy = BackendPolicy::Auto;
        }
        self.backend.set_policy(policy)?;
        let opened = self.rebuild_stream(old_rate, frames);
        let Some(why) = self.driver_refusal().or(opened.err()) else {
            return Ok(());
        };
        self.backend.pick_driver(old_pick);
        let _ = self.backend.set_policy(old_policy);
        let still = format!("Still playing through {current}.");
        let lost = self.reopen(running, old_rate, old_frames).err();
        Err(format!("{why} {}", lost.unwrap_or(still)))
    }

    /// Reopens a driver that asked for it, at the rate and size it was changed to.
    pub fn follow_driver(&mut self) -> Result<(), String> {
        self.refuse_while_rendering()?;
        self.backend.follow_driver();
        self.retry_driver()
    }

    /// Opens the selected driver again. After an error there is no stream, and the driver is
    /// still the one selected.
    pub fn retry_driver(&mut self) -> Result<(), String> {
        self.refuse_while_rendering()?;
        self.backend.stay_on_driver();
        let began = std::time::Instant::now();
        let opened = self.rebuild_stream(self.sample_rate, self.buffer_size_frames);
        if opened.is_err() {
            // The wait for the next try starts after this one, however long it took.
            self.open_secs += began.elapsed().as_secs_f64();
        }
        opened
    }

    /// Leaves the running driver for the next backend.
    pub fn give_up_driver(&mut self, why: &str) -> Result<(), String> {
        self.refuse_while_rendering()?;
        self.backend.give_up_driver(why);
        self.rebuild_stream(self.sample_rate, self.buffer_size_frames)
    }

    /// Where live inputs are listed and opened; `None` for a backend with
    /// no inputs.
    pub fn input_backend(&self) -> Option<Arc<dyn crate::audio_input::AudioInputBackend>> {
        self.backend.inputs()
    }

    /// The hardware outputs the backend could link an extra output to, by device.
    pub fn outputs(&self) -> Vec<crate::audio_backend::OutputDevice> {
        self.backend.outputs()
    }

    /// Asks the stream for the hardware outputs beside the main pair (`Unsupported` on a backend
    /// without them).
    pub fn set_extra_outputs(
        &mut self,
        outputs: &[crate::audio_backend::ExtraOutput],
    ) -> Result<(), crate::audio_backend::ExtraOutputsError> {
        self.extra_outputs = outputs.to_vec();
        match self.stream.as_mut() {
            Some(stream) => stream.set_extra_outputs(outputs),
            None => Err(crate::audio_backend::ExtraOutputsError::Failed(
                "no audio stream".to_string(),
            )),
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

    /// The wraps of the running audio take (see `take_timing::PassStamps`).
    pub(crate) fn pass_stamps(&self) -> crate::take_timing::PassStamps {
        self.shared.pass_stamps.read()
    }

    /// When output frame 0 was heard, on `live_events::now_ns`'s clock;
    /// `None` before the first block.
    pub(crate) fn output_frame0_ns(&self) -> Option<i64> {
        self.shared.output_timing.frame0_ns()
    }

    /// The output latency the last block reported, in frames at the engine rate.
    pub(crate) fn output_latency_frames(&self) -> u64 {
        let ns = self.shared.output_latency_ns.load(Ordering::Relaxed) as u128;
        (ns * u128::from(self.sample_rate) / 1_000_000_000) as u64
    }

    /// How long before an anchored start's wall time it must be posted to be heard on time: the
    /// output latency the last block reported, the master lateness and two observed periods.
    pub(crate) fn anchor_safe_lead_ns(&self) -> u64 {
        let frames = self.output_latency_frames()
            + gui_heard_lateness(&self.shared)
            + 2 * u64::from(self.observed_buffer_frames().unwrap_or(0));
        frames * 1_000_000_000 / u64::from(self.sample_rate.max(1))
    }

    /// How many frames after a block's first frame its audio is heard (`heard_lateness`).
    #[cfg(test)]
    pub(crate) fn heard_lateness_frames(&self) -> u64 {
        heard_lateness(&self.shared)
    }

    /// The output's measured line on the wall clock (`clock_drift`).
    pub(crate) fn output_drift_fit(&self) -> Option<crate::clock_drift::DriftFit> {
        self.shared.output_timing.fit()
    }

    /// The song beat the speakers play at wall-clock time `ns` (`live_events::now_ns`): the
    /// latest block's first song position, heard when its output frame plus the master
    /// lateness is (the drift line of `output_timing`), carried on through `map`. `None` while
    /// stopped or before the line has a first quarter second. A read of published stamps; the
    /// callback does nothing more for it. A loop wrap between the block and `ns` is not seen (the
    /// lock compares phase within a beat, which a wrap of whole beats leaves alone).
    pub(crate) fn song_beat_heard_at(&self, ns: i64, map: &TempoMap) -> Option<f64> {
        self.heard_at(ns, map).map(|(_, beat)| beat)
    }

    /// The song beat and the beats played since the latest start at wall-clock time `ns`:
    /// `song_beat_heard_at`'s extrapolation, and that added to the beats the latest block had
    /// played (`beats_played`, which a loop wrap or a seek does not move). One read of the
    /// stamps, so both come from the same block.
    pub(crate) fn heard_beats_at(&self, ns: i64, map: &TempoMap) -> Option<HeardBeats> {
        self.heard_at(ns, map).map(|(stamps, song)| HeardBeats {
            song,
            played: stamps.latest_beats_played + song - stamps.latest_song_beat,
        })
    }

    /// The latest stamps and the song beat heard at `ns` (see `song_beat_heard_at`).
    fn heard_at(
        &self,
        ns: i64,
        map: &TempoMap,
    ) -> Option<(crate::take_timing::TransportStamps, f64)> {
        let stamps = self.shared.transport_stamps.read();
        if !stamps.latest_playing {
            return None;
        }
        let fit = self.shared.output_timing.fit()?;
        let heard_ns = fit.wall_ns_at((stamps.latest_frame + stamps.latest_lateness) as f64);
        let from = map.seconds_at(stamps.latest_song_beat);
        let elapsed = (ns as f64 - heard_ns) / 1e9;
        if from + elapsed >= 0.0 {
            return Some((stamps, map.beat_at(from + elapsed)));
        }
        // Back past the song start (a block right after a loop wrap, a tick just before it):
        // the map ends there, so mirror the forward stretch (exact for the flat follow map).
        Some((
            stamps,
            2.0 * stamps.latest_song_beat - map.beat_at(from - elapsed),
        ))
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
    pub(crate) fn publish_stamp_for_test(
        &self,
        song_sample: u64,
        song_beat: f64,
        block_start_ns: u64,
    ) {
        self.shared
            .transport_stamps
            .publish_block(crate::take_timing::BlockStamp {
                frames: 256,
                song_sample,
                song_beat,
                playing: true,
                block_start_ns,
                ..Default::default()
            });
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

    /// Ends the Browser's preview, and nothing else.
    pub fn preview_stop(&self) {
        self.shared.preview.replace_source(None);
    }

    /// Whether a stream is open (a failed rebuild, or a rate change in
    /// progress, leaves none).
    pub fn has_stream(&self) -> bool {
        self.stream.is_some()
    }

    /// The Ableton Link audio half (`app_link_sync.rs` is its GUI side).
    pub(crate) fn link(&self) -> &crate::link_sync::LinkAudio {
        &self.shared.link
    }

    /// Stops the device stream (dropping it joins its callback thread): what a quit does before
    /// anything the callback could still be reaching is torn down.
    pub(crate) fn stop_stream(&mut self) {
        self.stream = None;
    }

    /// The newest block serial the callback has started (the GUI clock for heard values).
    pub fn block_serial(&self) -> u64 {
        self.shared.block_serial.load(Ordering::Relaxed)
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

    /// The reason a backend gave for the pending rebuild request, cleared
    /// on read; `None` for the panic loop's own request.
    pub fn take_rebuild_reason(&self) -> Option<String> {
        self.shared.rebuild_reason.take()
    }

    /// The newest stream error's message, cleared on read.
    pub fn take_stream_error_message(&self) -> Option<String> {
        self.shared.last_stream_error.take()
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

    /// See `sample_rates`.
    pub fn sample_rates(&self) -> &[u32] {
        &self.sample_rates
    }

    /// See `rate_fixed`.
    pub fn sample_rate_is_fixed(&self) -> bool {
        self.rate_fixed
    }

    /// Whether a buffer change rebuilds the stream (false: the server takes the request
    /// itself, so a running take survives it).
    pub fn buffer_change_needs_rebuild(&self) -> bool {
        !self
            .stream
            .as_ref()
            .is_some_and(|s| s.applies_buffer_requests())
    }

    /// Whether the stream holds a quantum it forced on the server.
    pub fn buffer_force_active(&self) -> bool {
        self.stream
            .as_ref()
            .is_some_and(|s| s.buffer_force_active())
    }

    /// Rebuilds the stream at a new buffer size (`None` = device default), or, when the
    /// server applies requests itself, asks it; tracks, effects and transport are `Arc`-shared and untouched. If
    /// the new stream can't be built, falls back to one at the old size.
    pub fn set_buffer_size(&mut self, frames: Option<u32>) -> Result<(), String> {
        self.refuse_while_rendering()?;
        let rate = self.sample_rate;
        let old_frames = self.buffer_size_frames;
        // A server that takes the request itself (JACK) needs no rebuild; `Err` keeps the
        // old size.
        if let Some(stream) = self.stream.as_mut() {
            if stream.request_buffer_frames(frames)? {
                self.buffer_size_frames = frames;
                let running = frames.or(self.observed_buffer_frames());
                if let Some(log) = &self.shared.cost_log {
                    log.set_stream(running, self.sample_rate, self.backend.name());
                }
                return Ok(());
            }
        }
        if let Err(e) = self.rebuild_stream(rate, frames) {
            if frames != old_frames {
                let _ = self.rebuild_stream(rate, old_frames);
            }
            return Err(e);
        }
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
        let driver = self.running_driver();
        self.stream = None;
        self.reactivate_plugins(rate);
        let opened = self.rebuild_stream(rate, frames);
        // A driver refused at the new rate goes on at the old one, though the fallback opened.
        if let Some(why) = driver.and_then(|_| self.driver_refusal()) {
            self.reopen(BackendId::Driver.name(), old_rate, frames)
                .map_err(|e| format!("{why} {e}"))?;
            return Err(why);
        }
        if let Err(e) = opened {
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
    fn reactivate_plugins(&mut self, rate: u32) -> usize {
        self.plugin_rate = rate;
        let tracks = self.shared.published_tracks();
        let mut refused = 0;
        for track in &tracks {
            refused += usize::from(!track.reactivate_instrument(rate));
            for chain in track.effect_chains() {
                refused += chain.reactivate_all(rate);
            }
        }
        refused + self.master_effects.reactivate_all(rate)
    }

    /// Recreates only the backend stream (which re-queries the device).
    /// The old stream is dropped first (which joins its callback thread):
    /// two live streams would run two `mix_callback`s at once, breaking the
    /// single-writer rule on `playhead_samples`, the frame clock and the
    /// dropout counts.
    fn rebuild_stream(&mut self, rate: u32, frames: Option<u32>) -> Result<(), String> {
        let began = std::time::Instant::now();
        self.stream = None;
        let callbacks = self.stream_callbacks();
        let mut request = StreamRequest {
            sample_rate: rate,
            buffer_frames: self.frames_on_backend(frames),
        };
        let backend_before = self.backend.name();
        let mut stream = match self.backend.open(request, callbacks) {
            Ok(stream) => stream,
            // The backend gave up on its selection and moved to the next
            // candidate: one more try there (the callbacks were spent).
            Err(_) if self.backend.name() != backend_before => {
                request.buffer_frames = self.frames_on_backend(frames);
                self.backend.open(request, self.stream_callbacks())?
            }
            Err(e) => return Err(e),
        };
        let format = stream.format().clone();
        // A server may grant another rate than asked (JACK's own); plugins and the
        // master clip's oversampling follow the stream, whichever path rebuilt it.
        if format.sample_rate != self.plugin_rate {
            self.reactivate_plugins(format.sample_rate);
            self.set_oversampling_factor(default_oversampling_factor(format.sample_rate));
        }
        // A backend that has none (cpal) refuses; the list stays for the next stream.
        if !self.extra_outputs.is_empty() {
            let _ = stream.set_extra_outputs(&self.extra_outputs);
        }
        stream.start()?;
        crate::clap_host::publish_worker_context(stream.worker_context());
        self.sample_rates = format.rates.clone();
        self.rate_fixed = format.rate_fixed_by_server;
        self.sample_rate = format.sample_rate;
        self.stream_backend = self.backend.name();
        self.buffer_size_frames = stream.taken_buffer_frames(request.buffer_frames);
        if let Some(log) = &self.shared.cost_log {
            let frames = self.buffer_size_frames;
            log.set_stream(frames, format.sample_rate, self.stream_backend);
        }
        self.stream = Some(stream);
        self.open_secs += began.elapsed().as_secs_f64();
        Ok(())
    }

    /// The size to ask the selected backend for: `frames`, but a driver's size is its own, so a
    /// change to or from a driver starts at what the new backend starts with.
    fn frames_on_backend(&self, frames: Option<u32>) -> Option<u32> {
        let (now, before) = (self.backend.name(), self.stream_backend);
        if now != before && [now, before].contains(&BackendId::Driver.name()) {
            self.backend.startup_buffer()
        } else {
            frames
        }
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

    /// The backend runs faster than real time (JACK freewheel).
    pub fn freewheeling(&self) -> bool {
        self.stream.as_ref().is_some_and(|s| s.freewheeling())
    }

    /// Whether the stream's main outputs still reach anything (`AudioStream::output_links`).
    pub fn output_links(&self) -> crate::audio_backend::OutputLinks {
        self.stream
            .as_ref()
            .map_or(crate::audio_backend::OutputLinks::Unchecked, |s| {
                s.output_links()
            })
    }

    /// Asks the watchdog for a rebuild when the default output moved away from the stream's
    /// device (`AudioStream::default_moved_away`).
    pub fn follow_default_output(&self) {
        if self.stream.as_ref().is_some_and(|s| s.default_moved_away()) {
            self.shared
                .reset_requested(crate::audio_backend::OUTPUT_DEVICE_LOST);
        }
    }

    /// Links the main outputs again (`AudioStream::relink_outputs`).
    pub fn relink_outputs(&self, wait: std::time::Duration) -> crate::audio_backend::Relink {
        self.stream
            .as_ref()
            .map_or(crate::audio_backend::Relink::Unsupported, |s| {
                s.relink_outputs(wait)
            })
    }

    /// The Audio popup's "Reconnect audio": relinks the outputs where the backend links them
    /// (JACK, retrying a refusal for 2 s), else recreates the stream as the watchdog does.
    pub fn reconnect_outputs(&mut self) -> Result<Reconnected, String> {
        use crate::audio_backend::Relink;
        match self.relink_outputs(std::time::Duration::from_secs(2)) {
            Relink::Linked { to } => Ok(Reconnected::Relinked { to }),
            Relink::NotLinked { why } => Err(why),
            Relink::Unsupported => {
                self.refuse_while_rendering()?;
                self.rebuild_stream(self.sample_rate, self.buffer_size_frames)?;
                Ok(Reconnected::Rebuilt)
            }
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
    /// heartbeat hasn't moved for `stream_dead_after` (the stream is dead). Tracks that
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

    /// The Browser's Preview gain (`PREVIEW_GAIN_MIN_DB..=PREVIEW_GAIN_MAX_DB`).
    pub fn set_preview_gain_db(&self, db: f32) {
        self.shared.preview.set_gain_db(db);
    }

    /// The A/B switch: `Some(id)` plays that Reference track instead of the song through a 5 ms
    /// crossfade (a track that is no rendered Reference leaves the song), `None` the song. Live
    /// only: a render never reads it.
    pub fn set_ab_source(&self, reference: Option<u64>) {
        debug_assert_ne!(reference, Some(0), "0 is the song");
        self.shared
            .ab_source
            .store(reference.unwrap_or(0), Ordering::Relaxed);
    }

    #[cfg_attr(not(test), allow(dead_code))] // the GUI reads its own state; the tests read this
    pub fn ab_source(&self) -> Option<u64> {
        Some(self.shared.ab_source.load(Ordering::Relaxed)).filter(|id| *id != 0)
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
        let tempo = self.shared.published_start_bpm();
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
        self.shared.count_in_wanted.store(true, Ordering::Relaxed);
        // Set last: this is what `is_counting_in` checks, so a concurrent
        // reader never sees a nonzero target before elapsed/finished are
        // already reset.
        self.shared
            .count_in_target_samples
            .store(bar_samples, Ordering::Release);
    }

    /// Whether a count-in just finished, cleared on read. The GUI's
    /// response is simply to start playback for real (`set_playing(true)`). A finish the
    /// GUI cancelled or stopped since the count-in began (the callback's last block can
    /// still report it) reads as false. The mark is consumed only when a finish is reported:
    /// the GUI polls every frame, and a poll during the count-in must leave it standing; a
    /// cancel clears it, so a late finish reads false.
    pub fn take_count_in_finished(&self) -> bool {
        self.shared.count_in_finished.swap(false, Ordering::Relaxed)
            && self.shared.count_in_wanted.swap(false, Ordering::Relaxed)
    }

    /// What the callback's last block does when it ends a count-in the GUI just cancelled.
    #[cfg(test)]
    pub(crate) fn report_count_in_finished_by_hand(&self) {
        self.shared.count_in_finished.store(true, Ordering::Relaxed);
    }

    /// Ends a count-in in progress without starting or moving anything.
    pub fn cancel_count_in(&self) {
        self.shared.cancel_count_in();
    }

    pub fn seek(&self, beats: f32) {
        if !self.is_rendering() {
            self.shared.post_seek(beats as f64);
        }
    }

    /// `seek` to `beats` for a start that began at `at_ns` (`live_events::now_ns`, an external
    /// clock's Start): the block that applies it begins that much later in the song, by the
    /// time between `at_ns` and when the block is heard, so the song sounds on time.
    pub fn seek_anchored(&self, beats: f32, at_ns: u64) {
        self.seek_anchored_within(beats, at_ns, MAX_ANCHOR_AHEAD_NS);
    }

    /// `seek_anchored` for a start that may be up to `max_ahead_ns` in the future (a Link
    /// launch waits for the session's bar). The transport holds until the anchor is heard,
    /// whether it plays yet or not.
    pub fn seek_anchored_within(&self, beats: f32, at_ns: u64, max_ahead_ns: i64) {
        if !self.is_rendering() {
            self.shared
                .post_seek_anchored(beats as f64, at_ns, max_ahead_ns);
        }
    }

    /// Drops a pending anchor: its seek lands at the next block, the song starts there at once.
    pub fn cancel_anchor(&self) {
        self.shared
            .pending_anchor_ns
            .store(NO_ANCHOR, Ordering::Relaxed);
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

    /// Whether the song may be shared as MIDI clock: false for the length of a Listen.
    pub(crate) fn set_clock_out_shared(&self, shared: bool) {
        self.shared
            .clock_out_shared
            .store(shared, Ordering::Release);
    }

    /// The Send offset: how much later (+) or earlier (-) the clock messages are due.
    pub(crate) fn set_midi_clock_out_offset_ns(&self, offset_ns: i64) {
        self.shared
            .midi_clock_out_offset_ns
            .store(offset_ns, Ordering::Relaxed);
    }

    /// Publishes the song's tempo map (flat, or the tempo row's compile) unless it is the one
    /// last published; a change keeps the playhead's beat position: the callback remaps it
    /// (see `begin_block`).
    pub(crate) fn publish_map(&self, map: TempoMap) {
        self.shared.publish_map(map);
    }

    /// Tests: the start tempo of the map last published.
    #[cfg(test)]
    pub(crate) fn published_start_bpm(&self) -> f64 {
        self.shared.published_start_bpm()
    }

    /// The generation of the map last published: clip schedules carry the one they were
    /// resolved with (`ClipSchedule::map_generation`).
    pub fn map_generation(&self) -> u64 {
        self.shared.map_generation()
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

    /// Threads the open stream's backend keeps busy per block besides the
    /// callback; 0 without a stream.
    pub fn backend_threads(&self) -> usize {
        self.stream.as_ref().map_or(0, |s| s.backend_threads())
    }

    /// Where the stream's callback priority stands, which the parallel graph's workers must
    /// match (`WorkerPriority`).
    pub fn worker_priority(&self) -> WorkerPriority {
        use crate::audio_backend::worker_context::CallbackPriorityState as State;
        let Some(priority) = self.stream.as_ref().and_then(|s| s.callback_priority()) else {
            return WorkerPriority::RoleConstants;
        };
        match priority.state() {
            State::Pending => WorkerPriority::Pending,
            State::Known(p) => WorkerPriority::Known(p),
            State::NotRealtime => WorkerPriority::NotRealtime,
        }
    }

    /// Publishes the stream's worker context again under a fresh generation, on the same
    /// priority hint, so every pool worker rejoins at the priority now known. Costs each
    /// worker that must change class one RealtimeKit action.
    pub fn republish_worker_context(&self) {
        if let Some(stream) = &self.stream {
            let context = stream.worker_context();
            crate::clap_host::publish_worker_context(
                crate::audio_backend::worker_context::WorkerContext::new(
                    crate::audio_backend::worker_context::next_generation(),
                    context.kind,
                ),
            );
        }
    }

    /// Once a frame: the stream's `worker_priority`, republishing the worker context the first
    /// time a priority is `Known` for this stream (the workers joined at the role constants
    /// before the callback ran) and logging once when the callback turned out not real-time.
    /// `seen` is the last stream and state this saw. The flag says this call republished.
    pub fn follow_worker_priority(
        &self,
        seen: &std::cell::Cell<Option<(u64, WorkerPriority)>>,
    ) -> (WorkerPriority, bool) {
        let now = self.worker_priority();
        let mut republished = false;
        let generation = self
            .stream
            .as_ref()
            .map_or(0, |s| s.worker_context().generation);
        if seen.get() != Some((generation, now)) {
            match now {
                WorkerPriority::Known(_) => {
                    self.republish_worker_context();
                    republished = true;
                }
                WorkerPriority::NotRealtime => {
                    eprintln!("JACK callback is not real-time; the parallel graph stays off");
                }
                WorkerPriority::RoleConstants | WorkerPriority::Pending => {}
            }
            seen.set(Some((generation, now)));
        }
        (now, republished)
    }

    /// GUI: Grid assist's division, 0 for off (`EngineShared::grid_assist`); stored only when
    /// it changed.
    pub(crate) fn set_grid_assist(&self, division: u32) {
        let grid = &self.shared.grid_assist;
        if grid.load(Ordering::Relaxed) != division {
            grid.store(division, Ordering::Relaxed);
        }
    }

    /// Grid assist's division as the GUI last published it, 0 for off.
    #[cfg(test)]
    pub(crate) fn grid_assist(&self) -> u32 {
        self.shared.grid_assist.load(Ordering::Relaxed)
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
    /// a range, `(0, 0)`. An unusable pair loops the whole song, and is no drawn range
    /// (`LoopSamples::resolve`, `valid`).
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

    /// Master peak, dBFS, before the hard clip (combined, every channel).
    pub fn master_level_dbfs(&self) -> f32 {
        self.shared.master_level_dbfs.get()
    }

    /// A handle on the readings any thread may take without the GUI.
    pub(crate) fn watch(&self) -> EngineWatch {
        EngineWatch(self.shared.clone())
    }

    /// From now on the hold counts only the blocks that start `from..until` frames after the
    /// latest Play; the hold is emptied after the change, so nothing outside the span stays.
    pub(crate) fn set_master_peak_span(&self, from: u64, until: u64) {
        let [span_from, span_until] = &self.shared.master_peak_span;
        span_from.store(from, Ordering::Relaxed);
        span_until.store(until, Ordering::Relaxed);
        self.shared.take_master_peak_hold_dbfs();
    }

    /// Master left-channel peak, dBFS, post hard-clip.
    pub fn master_level_l_dbfs(&self) -> f32 {
        self.shared.master_level_l_dbfs.get()
    }

    /// Master right-channel peak, dBFS, post hard-clip.
    pub fn master_level_r_dbfs(&self) -> f32 {
        self.shared.master_level_r_dbfs.get()
    }

    /// Master short-term LUFS (the last 3 s).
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

    /// The beat the callback stored at the end of its last block.
    fn raw_playhead_beats(&self) -> f32 {
        f64::from_bits(self.shared.playhead_beat_bits.load(Ordering::Relaxed)) as f32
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

/// The running stream's block period in ns, stored by the callback each block. One engine
/// runs at a time; a second one in a test only moves the bound within `stream_dead_after`.
static BLOCK_PERIOD_NS: AtomicU64 = AtomicU64::new(0);

/// How long a stalled heartbeat must stand still before the stream counts as dead: 50 ms, or
/// three block periods when blocks are longer (a 4096-frame JACK block is 85 ms).
fn stream_dead_after() -> std::time::Duration {
    dead_after_for_block_period(BLOCK_PERIOD_NS.load(Ordering::Relaxed))
}

pub(crate) fn dead_after_for_block_period(period_ns: u64) -> std::time::Duration {
    const FLOOR: std::time::Duration = std::time::Duration::from_millis(50);
    FLOOR.max(std::time::Duration::from_nanos(period_ns.saturating_mul(3)))
}

/// Polls `done` every `poll` until it holds (returns `true`), `timeout`
/// passed, or the callback's `heartbeat` stood still for `stream_dead_after`
/// (no audio block is coming). For a GUI-side wait on something only the
/// audio thread does.
pub(crate) fn wait_while_callback_runs(
    heartbeat: &AtomicU64,
    timeout: std::time::Duration,
    poll: std::time::Duration,
    mut done: impl FnMut() -> bool,
) -> bool {
    let dead_after = stream_dead_after();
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
        if now - start >= timeout || now - last_beat_at >= dead_after {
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
        // A new stream goes on from the last serial any stream used (a rebuild, a render).
        scratch.routing.block_serial = shared.block_serial.load(Ordering::Relaxed) + 1;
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
        BLOCK_PERIOD_NS.store(
            block.frames as u64 * 1_000_000_000 / sample_rate.max(1) as u64,
            Ordering::Relaxed,
        );
        // Read only with the cause log on and no render running.
        let logging = shared.cost_log.is_some() && !shared.render.is_active();
        let process_start = logging.then(std::time::Instant::now);
        scratch.cost.begin_callback(block.first_frame);
        // A render's synthetic times say nothing about when the device
        // plays a frame.
        scratch.routing.heard = None;
        if !shared.render.is_active() && !shared.freewheeling.load(Ordering::Relaxed) {
            let heard_ns = block.callback_ns.saturating_add(block.output_latency_ns) as i64;
            scratch.routing.heard = Some((block.first_frame, heard_ns));
            if shared.timing_restart.swap(false, Ordering::Acquire) {
                drift.restart();
                shared.output_timing.restart();
            }
            shared
                .output_latency_ns
                .store(block.output_latency_ns, Ordering::Relaxed);
            shared
                .output_timing
                .observe(block.first_frame, heard_ns, sample_rate);
            if let Some(fit) = drift.observe(block.first_frame, heard_ns) {
                shared.output_timing.publish_fit(&fit);
            }
        }
        scratch.next_out_frame = block.first_frame;
        // When this callback's first frame is heard (output latency and master lateness), for
        // MIDI clock out.
        let lateness_ns = heard_lateness_ns(shared, sample_rate);
        scratch.clock_out.begin_callback(
            crate::live_events::now_ns(),
            block.output_latency_ns,
            shared.midi_clock_out_offset_ns.load(Ordering::Relaxed),
            lateness_ns,
            block.frames,
            sample_rate,
        );
        // Link evaluates at the instant the block is heard; a render and freewheeling have no
        // heard time. The tick itself runs in `mix_callback`, once the block's clock is known.
        scratch.link_heard_ns = scratch.routing.heard.is_some().then(|| {
            let heard_ns = block
                .callback_ns
                .saturating_add(block.output_latency_ns)
                .saturating_add(lateness_ns);
            (
                heard_ns,
                block.frames as u64 * 1_000_000_000 / u64::from(sample_rate.max(1)),
            )
        });
        // A backend can hand over more frames than any buffer is sized for
        // (cpal's ALSA backend: a long default period at a high rate, or
        // the catch-up after an xrun), so render in blocks of at most
        // `MAX_BLOCK_FRAMES`. Each `mix_callback` call is a self-contained
        // block (playhead, count-in and loop wrap all advance per call), so
        // splitting a callback is exact.
        // The extra outputs belong to the callback as a whole: only a single chunk (every
        // backend that has them, JACK, refuses more than `MAX_BLOCK_FRAMES`) can write them.
        // An anchored start that falls inside the callback cuts it there (two chunks).
        let split = (shared.playing.load(Ordering::Relaxed)
            && shared.pending_seek.load(Ordering::Relaxed) != NO_SEEK)
            .then(|| shared.pending_anchor_ns.load(Ordering::Relaxed))
            .filter(|anchor| *anchor != NO_ANCHOR)
            .and_then(|anchor| {
                block_clock::anchor_split_frame(
                    shared,
                    scratch.routing.heard,
                    anchor,
                    block.frames,
                    sample_rate,
                )
            });
        let single_chunk = block.frames <= crate::effects::MAX_BLOCK_FRAMES && split.is_none();
        let mut hardware = HardwareBlock {
            extra_outputs: std::mem::replace(&mut block.extra_outputs, ExtraOutputs::empty()),
            heard_ns: block.callback_ns.saturating_add(block.output_latency_ns),
            first_frame: block.first_frame,
        };
        if !single_chunk && !hardware.extra_outputs.is_empty() {
            DropoutCounters::add(&shared.dropouts.hardware_out_lost, 1);
            hardware.extra_outputs = ExtraOutputs::empty();
        }
        let panicked =
            render_in_blocks(block.output, out_channels, consecutive_panics, split, |b| {
                crate::lock::as_audio_thread(|| {
                    mix_callback(b, out_channels, sample_rate, shared, scratch, &mut hardware)
                });
            });
        // Only the first chunk may tick: its beat is the one the heard time is for.
        scratch.link_heard_ns = None;
        // Counted, not printed: this is the audio thread (the GUI reports
        // `DropoutCounters`).
        DropoutCounters::add(&shared.dropouts.panicked_blocks, panicked);
        if panicked > 0 {
            // A recovered block is silence on the main pair; the extra outputs held whatever
            // the tracks had summed before the panic.
            for buffer in hardware.extra_outputs.iter_mut() {
                buffer.samples.fill(0.0);
            }
        }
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
            crate::gui_wake::wake();
        }
    }
}

impl StreamEvents for EngineShared {
    fn xrun(&self) {
        self.dropouts.xruns.fetch_add(1, Ordering::Relaxed);
    }

    fn stream_error(&self, message: &str) {
        // Atomics only: this may run on the audio thread. The GUI writes the (stamped) line.
        self.last_stream_error.set(message);
        self.dropouts.stream_errors.fetch_add(1, Ordering::Relaxed);
    }

    fn shutdown(&self, reason: &str) {
        self.rebuild_reason.set(reason);
        self.needs_rebuild.store(true, Ordering::Release);
        crate::gui_wake::wake();
    }

    fn reset_requested(&self, reason: &str) {
        self.rebuild_reason.set(reason);
        self.needs_rebuild.store(true, Ordering::Release);
        crate::gui_wake::wake();
    }

    fn latency_changed(&self) {
        self.timing_restart.store(true, Ordering::Release);
    }

    fn freewheel(&self, on: bool) {
        self.freewheeling.store(on, Ordering::Release);
        self.timing_restart.store(true, Ordering::Release);
    }

    fn input_feed_missed(&self) {
        self.dropouts
            .input_feed_missed
            .fetch_add(1, Ordering::Relaxed);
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
/// panicked in this call. A `split_frame` strictly inside the callback also ends a chunk
/// there (an anchored start, `block_clock::anchor_split_frame`).
fn render_in_blocks(
    output: &mut [f32],
    out_channels: usize,
    consecutive_panics: &mut u32,
    split_frame: Option<usize>,
    mut mix_block: impl FnMut(&mut [f32]),
) -> u32 {
    let mut panicked = 0;
    let channels = out_channels.max(1);
    let chunk_len = crate::effects::MAX_BLOCK_FRAMES * channels;
    // Where a chunk must end (`split_frame` is strictly inside the callback).
    let split = split_frame.map_or(usize::MAX, |frame| frame * channels);
    let (mut rest, mut done) = (output, 0);
    while !rest.is_empty() {
        let mut len = rest.len().min(chunk_len);
        if (done + 1..done + len).contains(&split) {
            len = split - done;
        }
        let (block, tail) = std::mem::take(&mut rest).split_at_mut(len);
        let mixed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| mix_block(block)));
        if mixed.is_err() {
            block.fill(0.0);
            panicked += 1;
            *consecutive_panics = consecutive_panics.saturating_add(1);
        } else {
            *consecutive_panics = 0;
        }
        (rest, done) = (tail, done + len);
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
    shared.playing.store(true, Ordering::Relaxed);
    let map = TempoMap::flat(DEFAULT_BPM);
    begin_block(&shared, &mut routing, 48_000, 256, 0, &map, false);
    // The take begins at the seek's position, which is where its range is judged.
    shared.audio_take.store(recording, Ordering::Relaxed);
    shared.post_seek(seek_beats);
    begin_block(&shared, &mut routing, 48_000, 256, 256, &map, false).transport
}

/// The one pan law, the Mixer's (`stereo::constant_power`, with its `constant_power_unity`): constant power, `pan` 0 (left) ..= 1
/// (right), as the (left, right) gains; -3 dB each at the center.
pub(crate) fn pan_law(pan: f32) -> (f32, f32) {
    stereo::constant_power(pan)
}

/// The Master's balance law (`stereo::balance`'s shape on 0..1, kept apart because turning
/// 0..1 into -1..1 is not bit-exact near the left edge): `pan` 0 (left) ..= 1 (right) as the (left,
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
    hardware: &mut HardwareBlock<'_>,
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
    let frame_count = output.len() / out_channels;
    // The only reader of the tempo map: installed once, before anything converts song time,
    // so the whole block (the workers included, which the join below waits for) sees one map.
    let installed = shared.tempo_map.refresh();
    let Some(map_guard) = shared.tempo_map.current() else {
        // Cannot happen (only this thread locks it); the block is silent (a preview too) and
        // counted.
        DropoutCounters::add(&dropouts.tempo_map_missed, 1);
        report_load(frame_count);
        return;
    };
    let timer = scratch.phase_start();
    let clock = begin_block(
        shared,
        &mut scratch.routing,
        sample_rate,
        frame_count,
        scratch.next_out_frame,
        &map_guard,
        installed,
    );
    scratch.phase_end(timer, |p| &mut p.begin_block);
    let lateness = heard_lateness(shared);
    shared
        .transport_stamps
        .publish_block(crate::take_timing::BlockStamp {
            frame: scratch.next_out_frame,
            frames: frame_count as u64,
            song_sample: clock.effective_base,
            song_beat: clock.song_pos_beats,
            playing: clock.is_playing,
            lateness,
            block_start_ns: clock.transport.system_time_ns as u64,
            beats_played: clock.beats_played,
        });
    let audio_take = clock.audio_take;
    let was_audio_take = shared.was_audio_take.swap(audio_take, Ordering::Relaxed);
    if audio_take && !was_audio_take {
        shared.pass_stamps.reset();
    }
    // A wrap only happens inside a looping pass, whose `cycle` starts at the range start.
    if let (true, Some(w), Some((range_start, _))) = (audio_take, clock.wrap_at, clock.cycle) {
        let at = scratch.next_out_frame + w as u64;
        shared.pass_stamps.push(at, range_start, lateness);
    }
    scratch.next_out_frame += frame_count as u64;
    if let Some((heard_ns, period_ns)) = scratch.link_heard_ns.take() {
        // Asked only once an align is taken: a seek posted since this block began is not in
        // its beat, and an align made with that beat would leave Link at the old position.
        let play = || {
            (clock.is_playing && shared.pending_seek.load(Ordering::Acquire) == NO_SEEK).then_some(
                crate::link_sync::BlockPlay {
                    song_beat: clock.song_pos_beats,
                    beats_played: clock.beats_played,
                },
            )
        };
        shared
            .link
            .tick(heard_ns, period_ns, play, crate::live_events::now_ns);
    }
    scratch.clock_out.process_block(
        shared.midi_clock_out_enabled.load(Ordering::Relaxed)
            && shared.clock_out_shared.load(Ordering::Acquire)
            && !rendering,
        &crate::midi_sync::clock_out::ClockBlock {
            is_playing: clock.is_playing,
            seeked: clock.seeked,
            base_sample: clock.base_sample,
            frame_count,
            wrap_at: clock.wrap_at,
            loop_start: clock.loop_start,
            song: clock.song,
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
        }
        // Planned first: automation on a slot is read at the song position
        // its audio carries, which needs the latencies.
        let timer = scratch.phase_start();
        let master_path_latency = plan_routing(
            tracks,
            &graph.routes,
            &mut scratch.routing,
            output,
            &clock,
            &shared.dropouts,
        );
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
            hardware,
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
    // The beat the playhead is at now: the GUI's, and the one a map install keeps.
    let playhead_beat = SongClock::new(clock.song.map(), clock.sr64)
        .beat_at_frame(shared.playhead_samples.load(Ordering::Relaxed) as f64);
    scratch.routing.playhead_beat = playhead_beat;
    shared
        .playhead_beat_bits
        .store(playhead_beat.to_bits(), Ordering::Relaxed);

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

/// Calls `mix_callback` directly with fabricated tracks and trivial
/// instruments — no plugin or device needed.
#[cfg(test)]
mod bus_routing_tests;
