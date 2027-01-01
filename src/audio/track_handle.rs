//! `TrackHandle`: per-track state shared between the GUI and the audio
//! callback.

use super::*;
use crate::live_events::{LiveEvent, LiveSource};

/// `TrackHandle::frozen_mode`: the track plays its plugins.
pub(super) const FROZEN_NONE: u8 = 0;
/// The buffer replaces the instrument and the input stage.
pub(super) const FROZEN_DRY: u8 = 1;
/// The buffer replaces everything up to the sidechain tap.
pub(super) const FROZEN_WET: u8 = 2;

/// A per-track buffer another track reads later in the same callback, with
/// the `block_serial` of the block that last filled it. A reader gets the
/// data only when the stamp is its own block's, so a track that did not
/// render this block (muted, skipped, its write busy) never hands over last
/// block's data. The stamp is stored only after a successful write. The
/// buffer is reached only through `read`, `write`, `try_open` and `resize`,
/// which count a busy lock in `graph_buffer_miss`.
pub(super) struct Stamped<T> {
    data: RwLock<Vec<T>>,
    stamp: AtomicU64,
}

/// What a block does with a track's live ring, decided once in `render_track` (and for a Group
/// in the pre-pass) and carried out by `TrackHandle::consume_live`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LiveFate {
    /// Every event reaches the instrument (through the live hold) and the recorder.
    Play,
    /// A muted track with an instrument: the recorder gets every event, the instrument only
    /// note-offs, so a held note ends and nothing queued fires on unmute.
    ReleasesOnly,
    /// A muted take track, or a muted track with no instrument: recorder only.
    CaptureOnly,
    /// A render or a frozen track: dropped unrecorded; what the live hold still holds ends.
    Discard,
}

/// What `Stamped::read` found.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Read<R> {
    /// The buffer is this block's; `f`'s result.
    Fresh(R),
    /// The buffer is not this block's (its track did not render): `f` did not run, nothing
    /// is counted.
    Stale,
    /// This block's buffer, but its lock was held: `f` did not run, one
    /// `graph_buffer_miss` counted.
    Busy,
}

impl<T> Stamped<T> {
    pub(super) fn new(capacity: usize) -> Self {
        Self {
            data: RwLock::new(Vec::with_capacity(capacity)),
            stamp: AtomicU64::new(0),
        }
    }

    /// Runs `f` on the buffer and stamps it with `serial`; `false` (no stamp, one miss
    /// counted) when the lock was busy.
    #[inline]
    pub(super) fn write(
        &self,
        serial: u64,
        counters: &DropoutCounters,
        f: impl FnOnce(&mut Vec<T>),
    ) -> bool {
        let Some(mut data) = self.try_open(counters) else {
            return false;
        };
        f(&mut data);
        drop(data);
        self.mark(serial);
        true
    }

    /// The write lock for a writer that fills the buffer over a longer stretch; call `mark`
    /// once it is dropped. `None` (one miss counted) when the lock was busy.
    #[inline]
    pub(super) fn try_open(
        &self,
        counters: &DropoutCounters,
    ) -> Option<std::sync::RwLockWriteGuard<'_, Vec<T>>> {
        let opened = self.data.try_write_ignore_poison().ok();
        if opened.is_none() {
            DropoutCounters::add(&counters.graph_buffer_miss, 1);
        }
        opened
    }

    pub(super) fn mark(&self, serial: u64) {
        self.stamp.store(serial, Ordering::Release);
    }

    /// Runs `f` on the buffer when it was filled for block `serial` and the lock is free.
    #[inline]
    pub(super) fn read<R>(
        &self,
        serial: u64,
        counters: &DropoutCounters,
        f: impl FnOnce(&[T]) -> R,
    ) -> Read<R> {
        if self.stamp.load(Ordering::Acquire) != serial {
            return Read::Stale;
        }
        match self.data.try_read_ignore_poison() {
            Ok(data) => Read::Fresh(f(&data)),
            Err(_) => {
                DropoutCounters::add(&counters.graph_buffer_miss, 1);
                Read::Busy
            }
        }
    }

    /// Sizes the buffer to `len` without stamping it, so a track that does not render keeps
    /// reading as stale. A busy lock counts one miss.
    pub(super) fn resize(&self, len: usize, counters: &DropoutCounters)
    where
        T: Default + Clone,
    {
        if let Some(mut data) = self.try_open(counters) {
            if data.len() != len {
                data.resize(len, T::default());
            }
        }
    }

    /// Test access: a copy of the buffer, whatever its stamp.
    #[cfg(test)]
    pub(super) fn contents(&self) -> Vec<T>
    where
        T: Clone,
    {
        self.data.read_ignore_poison().clone()
    }

    /// Test access: whether the buffer was filled for block `serial`.
    #[cfg(test)]
    pub(super) fn is_current(&self, serial: u64) -> bool {
        self.stamp.load(Ordering::Acquire) == serial
    }

    /// Test access: whether a writer panicked holding the lock.
    #[cfg(test)]
    pub(super) fn is_poisoned(&self) -> bool {
        self.data.is_poisoned()
    }

    /// Test access: holds the write lock so a reader or writer finds the buffer busy.
    #[cfg(test)]
    pub(super) fn hold(&self) -> std::sync::RwLockWriteGuard<'_, Vec<T>> {
        self.data.write_ignore_poison()
    }
}

/// Where an Output Bus's sum leaves: the extra-output slots of its left and right ports
/// (mono: one slot, fed the mean of both).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HardwareOut {
    pub slots: [Option<u32>; 2],
}

/// Where a MIDI Output Bus sends the notes of the tracks roped into it.
pub struct MidiOutTarget {
    pub queue: Arc<crate::midi::note_sender::NoteOutQueue>,
    /// 0-based wire channel.
    pub channel: u8,
}

/// A latency measurement's five pings, written by an Output Bus at known frames
/// (`hardware_bus::play_ping`). While one is published the Bus sends nothing else. The
/// click is preallocated here, on the GUI side; the callback only reads it and stamps
/// `started` and `sent_ns`.
pub struct Ping {
    pub plan: crate::hardware_latency::PingPlan,
    pub(super) click: Vec<f32>,
    /// Per ping: the frame it left at plus one, 0 while it has not.
    pub(super) started: [AtomicU64; crate::hardware_latency::PING_COUNT],
    /// Per ping: when it is heard (audio) or due to go out (MIDI), on `live_events::now_ns`'s
    /// clock.
    pub(super) sent_ns: [AtomicU64; crate::hardware_latency::PING_COUNT],
}

impl Ping {
    pub fn new(plan: crate::hardware_latency::PingPlan, click: Vec<f32>) -> Self {
        Self {
            plan,
            click,
            started: std::array::from_fn(|_| AtomicU64::new(0)),
            sent_ns: std::array::from_fn(|_| AtomicU64::new(0)),
        }
    }

    /// The frame each ping left at; `None` for one the callback never wrote whole.
    pub fn started_frames(&self) -> [Option<u64>; crate::hardware_latency::PING_COUNT] {
        std::array::from_fn(|i| self.started[i].load(Ordering::Acquire).checked_sub(1))
    }

    /// When each ping left, for the pings that did.
    pub fn sent_ns(&self) -> [Option<u64>; crate::hardware_latency::PING_COUNT] {
        let started = self.started_frames();
        std::array::from_fn(|i| started[i].map(|_| self.sent_ns[i].load(Ordering::Acquire)))
    }
}

/// MIDI channel-mode controllers `apply_panic` sends.
const ALL_SOUND_OFF: u8 = 120;
const ALL_NOTES_OFF: u8 = 123;
/// `live_off_at`'s empty cell.
const NO_LIVE_OFF: u32 = u32::MAX;

/// Per-track state shared between the GUI and the audio callback. Live
/// scalars are atomics; lists sit behind a `Mutex` the callback only
/// ever `try_lock`s (a miss skips that data for one block).
pub struct TrackHandle {
    /// Same `u64` as the GUI-side `Track::id`; lets the audio thread
    /// resolve a `ParameterOwner::TrackStrip(id)` target to this handle.
    pub(super) id: u64,
    /// Built-in Volume/Pan and Input gain/Input pan, shaped like a hosted
    /// plugin's parameter so automation addresses them uniformly
    /// (`ParameterOwner::TrackStrip`, indices in `parameters::strip`)
    /// with the same manual-drag-wins gate.
    pub volume_control: crate::effects::EffectControl,
    pub pan_control: crate::effects::EffectControl,
    /// The input stage's trim and pan (0..100, 50 = center), applied to
    /// the instrument's output and the live input before the effects.
    pub input_gain_control: crate::effects::EffectControl,
    pub input_pan_control: crate::effects::EffectControl,
    pub(super) muted: AtomicBool,
    /// The input stage drops what the live input delivers instead of mixing it: set on a take
    /// track, and on an Input Bus while its take track plays (`app_bus_hardware.rs`).
    pub(super) drain_monitor: AtomicBool,
    /// Frames the hardware round trip behind an Input Bus delays its return (set only while
    /// the Bus plays live): counted as this track's own latency, so compensation delays every
    /// other path to Master by it (`app_bus_hardware::publish_hardware`).
    pub(super) return_latency: AtomicU32,
    /// Piano-roll notes, republished by the GUI whenever they change.
    pub midi_notes: Published<PlacedNotes>,
    /// What `midi_notes` was last built from (GUI side): the caller's key for it (0: none)
    /// and the input itself. An unchanged key skips building; an unchanged input skips the
    /// point arrays. Kept here, with the handle, so a replaced handle starts unpublished.
    last_curved_notes: Mutex<(u64, Vec<CurvedNote>)>,
    /// The clips the engine plays itself on a Sample or Recording track
    /// (`clip_player.rs`); empty elsewhere.
    pub(super) clip_schedule: Published<ClipSchedule>,
    /// The key `clip_schedule` was last built under (GUI side; 0: none).
    last_clip_schedule_key: Mutex<u64>,
    /// Audio thread only: where the clip player left off.
    pub(super) clip_player: PlayerState,
    /// The instrument in this track's slot. Only the audio thread (and
    /// rare main-thread operations) lock this; live events go through
    /// `live_events`.
    pub(crate) instrument: AudioMutex<Option<Box<dyn Instrument>>>,
    /// Which of the 128 notes is sounding — lit up in the piano roll.
    pub(super) active_notes: [AtomicBool; 128],
    /// Per pitch: the absolute sample at which the currently-sounding
    /// scheduled note gets its note-off, frozen at onset time from the
    /// tempo live then. Recomputing it each block from the current tempo
    /// let a tempo change move the deadline behind the playhead and
    /// leave the note stuck on. `i64::MAX` = nothing scheduled.
    pub(super) scheduled_off_sample: [AtomicI64; 128],
    /// Audio thread only: per pitch, the latest frame an off for the key reached the instrument
    /// at in this block (`NO_LIVE_OFF`: none), so a clip note on the key starts or restarts
    /// behind it. The producer darkens a released key long before its off is drained, which
    /// says nothing about where in the block the off lands.
    live_off_at: [AtomicU32; 128],
    /// Whether any `live_off_at` cell is set, so a block with no live release clears nothing.
    live_off_pending: AtomicBool,
    /// The beat each deadline in `scheduled_off_sample` was booked at (`f64` bits), so a map
    /// install can put it back on its beat.
    pub(super) scheduled_off_beat: [AtomicU64; 128],
    /// The `TempoMap::generation` this track's deadlines were last put on (`render_track`).
    pub(super) map_generation_applied: AtomicU64,
    /// Per pitch: the release velocity the scheduled note-off carries,
    /// frozen with the deadline.
    pub(super) scheduled_release: [AtomicU8; 128],
    /// Per pitch: whether the scheduled note bypasses the MIDI effects
    /// (`PlacedMidiNote::bypass`), frozen with the deadline so its note-off
    /// and its mid-note points take the same path as its note-on.
    pub(super) scheduled_bypass: [AtomicBool; 128],
    /// The last `AudioEngine::reset_generation` this track's instrument was
    /// reset for (`apply_reset`). Written by whoever holds `instrument` for
    /// the reset: the audio thread, or `reset_offline` at shutdown.
    pub(super) reset_applied: AtomicU64,
    /// The last `AudioEngine::panic` generation this track's instrument
    /// got (`apply_panic`); audio thread.
    pub(super) panic_applied: AtomicU64,
    /// Insert-effect chain, run on this track's signal plus anything
    /// routed in.
    pub effects: EffectChain,
    /// The MIDI effects chain: plugins that change the notes before the
    /// instrument. Reach both chains through `effect_chains`; only the
    /// audio-specific paths (the sidechain taps, an Output Bus's strip) name
    /// `effects` alone. Its latency counts as the instrument's.
    pub midi_effects: EffectChain,
    /// The keys the MIDI effects stage holds on the instrument, by path, and
    /// the force-end due for them (`midi_stage::StageKeys`).
    pub(super) midi_held: super::midi_stage::StageKeys,
    /// This track's outgoing connections as the GUI last set them; the
    /// audio thread never reads this, it reads the published
    /// `TrackGraph` built from it (`AudioEngine::commit_routes`).
    pub(super) staged_routes: Mutex<StagedRoutes>,
    /// This track's final block (post-fader, post-compensation), what the
    /// tracks it feeds and Master pull from. Written once per rendered block
    /// by the track's own task; read only by tasks that start after it.
    pub(super) output: Stamped<f32>,
    /// This track's latest block, post-effects and *pre-fader*, for other
    /// tracks' sidechain-aware effects to read. Pre-fader on purpose: a
    /// sidechain feed track is conventionally pulled to zero on its fader.
    /// Written by this track's task, read by tasks that start after it.
    pub(super) sidechain_tap: Stamped<f32>,
    /// This block's notes as the track sent them (`note_log::RecordingSink`),
    /// in time order, for the effects that take this track as their MIDI
    /// source: cleared at the start of the track's render, filled during
    /// it, read by receivers later in the same callback (the tap's twin).
    /// Allocated once at `NOTE_LOG_ROOM`. Written by this track's task,
    /// read by tasks that start after it.
    pub(super) note_out: Stamped<crate::note_log::TapEvent>,
    /// How late every note in `note_out` is against the song: the MIDI chain latency it went
    /// through (`note_log_lateness`), stored by the writer before it marks the log.
    note_out_late: AtomicU32,
    /// A Group's notes of this block after its MIDI effects chain, in time order: written by
    /// the pre-pass before any track renders (`track_mix::run_group_chains`), read by each
    /// member instrument, which plays them as its own. Allocated once at `NOTE_LOG_ROOM`.
    pub(super) group_out: Stamped<crate::note_log::TapEvent>,
    /// The latency of the MIDI chain of the Group whose output this instrument plays (0: none),
    /// and whether this track is a Group (linked members or not): written by `plan_routing`
    /// each block, read by `instrument_latency_in_use` (a Group's chain delays its members'
    /// notes, never its own audio).
    group_midi_latency: AtomicU32,
    is_note_group: AtomicBool,
    /// Set by the GUI while a Groovebox Play has taken this instrument: it plays none of its
    /// Group's chain output, as it plays none of the Group's clips without a chain.
    group_notes_withheld: AtomicBool,
    /// Set by the GUI for a Reference track (`TrackKind::is_outside_mix`): its output stage is
    /// unity (no fader, no output pan law), so its tap, `output` and meters carry one level. Three
    /// gates read it: that output stage (`track_mix`), `push_level_meter` and the A/B stage's
    /// pick of its reference (`ab_stage`).
    outside_mix: AtomicBool,
    /// How many effect slots take this track as their MIDI source, kept by
    /// the GUI (`SlimphonicApp::sync_midi_inputs`); the note log is written
    /// only while it is above zero.
    note_listeners: AtomicU32,
    /// How long this track's last rendered block took on whichever thread
    /// ran it, ns (saturating, at least 1 once measured; 0 = never): the
    /// parallel graph sizes its workers and orders its tasks by it. Written
    /// only while the graph is enabled.
    pub(super) last_cost_ns: AtomicU32,
    /// The track renders on the callback thread whatever the graph does: a
    /// plugin on it assumes one audio thread (`app_tracks::KEEP_ON_ONE_CORE`, or
    /// the user's "Keep on one core").
    /// The GUI raises it before swapping such a plugin in and lowers it
    /// after the plugin is gone.
    process_on_caller: AtomicBool,
    /// Post-fader peak level in dBFS from the latest block, split by
    /// channel: the mixer paints these behind the Pan (left) and Gain
    /// (right) knobs respectively, so a genuinely stereo signal reads as
    /// two independent meters instead of one combined one. Mono output
    /// devices (`out_channels < 2` in `render_tracks`) publish the same
    /// combined reading to both.
    pub(super) level_l_dbfs_bits: AtomicU32,
    pub(super) level_r_dbfs_bits: AtomicU32,
    /// The plugin-delay-compensation line, sized once to
    /// `MAX_COMPENSATION_SAMPLES` (resizing on the audio thread would
    /// allocate). See `mix_callback`'s pre-pass. The audio thread `try_lock`s
    /// it; `clear_compensation_delays` locks it blocking, only while no
    /// stream runs.
    pub(super) compensation: Mutex<super::stereo_delay::StereoDelay>,
    /// A Reference track's loudness meter for Master's chart: built, replaced and freed by the
    /// GUI (`sync_level_meter`), only ever `Some` on a Reference; the audio thread `try_lock`s
    /// it after the output stage and skips the push when the GUI holds it.
    pub(super) level_meter: Mutex<Option<crate::metering::LevelMeter>>,
    /// The sample rate `level_meter` was built for, 0 while there is none (GUI-side check).
    level_meter_rate: AtomicU32,
    /// That meter's short-term LUFS and dB(A), written after each push.
    level_lufs: AtomicF32,
    level_dba: AtomicF32,
    /// Holds the track's input back until the slowest sidechain source of
    /// its effects arrives (`EffectChain::sidechain_wait`). Audio thread
    /// only.
    pub(super) sidechain_wait: Mutex<super::stereo_delay::StereoDelay>,
    /// Holds the track's own sound back by the latency of the audible tracks routed into it,
    /// before the two are mixed. Audio thread only.
    pub(super) own_sound_wait: Mutex<super::stereo_delay::StereoDelay>,
    /// Holds the received sum back by the track's instrument latency, so cabled-in sound and
    /// own sound meet at `instrument + incoming`. Audio thread only.
    pub(super) received_wait: Mutex<super::stereo_delay::StereoDelay>,
    /// The instrument's highest per-block CPU load since the GUI last took
    /// it, as a percentage of the block's real-time budget.
    pub(super) instrument_cpu_load: AtomicF32,
    /// The instrument's main-thread half and the calls that reach it, so GUI upkeep and state
    /// saves never contend with `process()`. Replaced together with `instrument` by
    /// `set_instrument`.
    pub(super) host: crate::plugin_host::PluginHost,
    /// Live note/controller events from the MIDI thread and the GUI,
    /// drained by the audio thread while it holds `instrument` — see
    /// `live_events`. Nothing outside the callback locks `instrument`
    /// for a live event any more.
    pub(crate) live_events: crate::live_events::LiveEventQueue,
    /// The current instrument's lock-free GUI readouts (Sampler
    /// playhead). Replaced only by `set_instrument`; the audio thread
    /// never touches this mutex.
    pub(super) readouts: Mutex<Arc<crate::plugin_readouts::PluginReadouts>>,
    /// What the instrument's output is checked with after each render.
    pub audio_guard: crate::plugin_readouts::AudioGuard,
    /// The instrument's latency in samples, which the audio thread reads
    /// for delay compensation without any lock. Set before a new
    /// instrument is published (`set_instrument`) and refreshed through the
    /// main-thread half (`refresh_instrument_latency`).
    pub(super) instrument_latency: AtomicU32,
    /// The fader/pan gain pair the previous block *ended* on, `NaN`
    /// until the first block — written only by the audio thread, so a
    /// fader move ramps linearly across the next block instead of
    /// stepping (zipper noise). See `ramp_gain`.
    pub(super) last_gain_l_bits: AtomicU32,
    pub(super) last_gain_r_bits: AtomicU32,
    /// The same, for the input stage's gain/pan pair.
    pub(super) last_input_gain_l_bits: AtomicU32,
    pub(super) last_input_gain_r_bits: AtomicU32,
    /// Whether the current instrument implements `clap.preset-load`;
    /// read once in `set_instrument` so the editor doesn't lock
    /// `instrument` every frame to ask.
    pub(super) instrument_loads_files: AtomicBool,
    /// This track's bound external input (Recording tracks only, `plans/
    /// 20260919.AudioInput.md`), if connected. Published on
    /// connect/disconnect; `input_capture` reads the GUI's copy.
    pub(super) input: Published<Option<Arc<dyn crate::audio_input::InputCapture>>>,
    /// An Audio Output Bus's hardware ports: its post-fader sum goes to their extra-output
    /// slots instead of Master. Published by the GUI (`app_bus_hardware::publish_hardware`).
    pub(super) hardware_out: Published<Option<HardwareOut>>,
    /// A MIDI Output Bus's port queue: the notes of the tracks roped into it are forwarded.
    pub(super) midi_out: Published<Option<Arc<MidiOutTarget>>>,
    /// A running latency measurement's pings, for an Output Bus.
    pub(super) ping: Published<Option<Arc<Ping>>>,
    /// The rendered buffer this track plays instead of its plugins
    /// (`frozen.rs`); the GUI publishes through `set_frozen`.
    pub(super) frozen: Published<Option<FrozenAudio>>,
    /// `frozen`'s tap as the audio thread installed it (`FROZEN_NONE`,
    /// `FROZEN_DRY`, `FROZEN_WET`), so latency planning and rendering
    /// agree for a whole block without locking `frozen`.
    frozen_mode: AtomicU8,
    /// Blocks in which the frozen buffer was played; tests tell a wrongly
    /// silent frozen track from one that is not frozen.
    pub frozen_blocks_played: AtomicU64,
    /// Audio thread: the instrument sat out blocks (the track muted or frozen), so it is
    /// reset before its next render and starts clean. A live key held across that stops
    /// sounding there; pressing it again plays it.
    pub(super) instrument_skipped: AtomicBool,
    /// Audio thread: after that reset a Group member chases the Group's sounding notes, at
    /// the first block that feeds its instrument and can (`SoundingNotes::chase`).
    pub(super) group_chase_due: AtomicBool,
    /// The last clip-bound automation value sent to the instrument per MIDI
    /// controller (`controller_slot`), `CONTROLLER_UNSENT` when the next
    /// evaluation must send. Audio thread only, besides `set_instrument`
    /// forgetting them under the instrument lock.
    pub(super) sent_controllers: [AtomicU16; CONTROLLER_SLOTS],
    /// Per controller slot (as `sent_controllers`), the
    /// `automation_override` epoch a live CC/pitch bend last arrived in:
    /// the clip-bound lane on that controller stays silent for the rest of
    /// that pass, so a hardware knob the user turned keeps its value.
    pub(super) controller_override: [AtomicU64; CONTROLLER_SLOTS],
}

/// CC 0..127, then pitch bend.
pub(super) const CONTROLLER_SLOTS: usize = 129;
/// Outside every CC (0..127) and pitch-bend (0..16383) value.
pub(super) const CONTROLLER_UNSENT: u16 = u16::MAX;

/// `sent_controllers`'s index and the wire value for one clip-bound
/// automation target at `value_percent` (0..100). 0..100% maps to CC
/// 0..127; pitch bend centers 50% on 8192 so a fresh flat clip (0%) doesn't
/// yank pitch to the floor.
pub(super) fn controller_slot(
    target: crate::midi_clip::MidiAutomationTarget,
    value_percent: f32,
) -> (usize, u16) {
    let cc_value = || (value_percent / 100.0 * 127.0).round().clamp(0.0, 127.0) as u16;
    match target {
        crate::midi_clip::MidiAutomationTarget::Cc(cc) => ((cc & 0x7f) as usize, cc_value()),
        crate::midi_clip::MidiAutomationTarget::ModWheel => (1, cc_value()),
        crate::midi_clip::MidiAutomationTarget::PitchBend => (
            CONTROLLER_SLOTS - 1,
            (((value_percent - 50.0) / 50.0) * 8191.0 + 8192.0)
                .round()
                .clamp(0.0, 16383.0) as u16,
        ),
    }
}

/// Drops the main-thread half before `instrument`, as `set_instrument`
/// does: a VST3 controller and view must go before the processor
/// (`vst3_host::Vst3Instrument`'s `Drop`). A CLAP plugin doesn't care; its
/// `ClapPluginCore` goes with whichever half is dropped last.
impl Drop for TrackHandle {
    fn drop(&mut self) {
        self.host.drop_native_gui();
    }
}

/// Headroom for plugin latency (a linear-phase EQ runs to a few
/// thousand samples); beyond it compensation reads clamp, not crash.
pub(crate) const MAX_COMPENSATION_SAMPLES: usize = 65_536;

/// The latest plugin whose reported latency was cut to
/// `MAX_COMPENSATION_SAMPLES`, as a status-bar line for
/// `take_latency_clamp_warning`.
static LATENCY_CLAMP_WARNING: Mutex<Option<String>> = Mutex::new(None);

/// A plugin-reported latency, cut to what compensation can delay by: a
/// buggy plugin reporting billions of samples must not overflow the sums
/// or stall every other track. Main thread; a cut leaves one warning for
/// the status bar.
pub(crate) fn clamp_plugin_latency(latency: u32, plugin: &str) -> u32 {
    let max = MAX_COMPENSATION_SAMPLES as u32;
    if latency <= max {
        return latency;
    }
    *LATENCY_CLAMP_WARNING.lock_ignore_poison() = Some(format!(
        "{plugin} reports {latency} samples of latency; compensating only {max}"
    ));
    max
}

/// The pending clamp warning, once (the app shows it each frame).
pub(crate) fn take_latency_clamp_warning() -> Option<String> {
    LATENCY_CLAMP_WARNING.lock_ignore_poison().take()
}

impl TrackHandle {
    pub fn new(id: u64) -> Arc<Self> {
        Arc::new(Self {
            id,
            volume_control: crate::effects::EffectControl::new(
                "Volume".to_string(),
                Arc::new(AtomicF32::new(crate::DEFAULT_VOLUME)),
                0.0,
                crate::VOLUME_MAX,
                crate::DEFAULT_VOLUME,
            ),
            pan_control: crate::effects::EffectControl::new(
                "Pan".to_string(),
                Arc::new(AtomicF32::new(crate::DEFAULT_PAN)),
                0.0,
                100.0,
                crate::DEFAULT_PAN,
            ),
            input_gain_control: crate::effects::EffectControl::new(
                "Input gain".to_string(),
                Arc::new(AtomicF32::new(crate::DEFAULT_VOLUME)),
                0.0,
                crate::VOLUME_MAX,
                crate::DEFAULT_VOLUME,
            ),
            input_pan_control: crate::effects::EffectControl::new(
                "Input pan".to_string(),
                Arc::new(AtomicF32::new(crate::DEFAULT_PAN)),
                0.0,
                100.0,
                crate::DEFAULT_PAN,
            ),
            muted: AtomicBool::new(false),
            drain_monitor: AtomicBool::new(false),
            return_latency: AtomicU32::new(0),
            midi_notes: Published::new(PlacedNotes::new(Vec::new())),
            last_curved_notes: Mutex::new((0, Vec::new())),
            last_clip_schedule_key: Mutex::new(0),
            clip_schedule: Published::new(ClipSchedule::default()),
            clip_player: PlayerState::new(),
            instrument: AudioMutex::new(None),
            active_notes: std::array::from_fn(|_| AtomicBool::new(false)),
            scheduled_off_sample: std::array::from_fn(|_| AtomicI64::new(i64::MAX)),
            live_off_at: std::array::from_fn(|_| AtomicU32::new(NO_LIVE_OFF)),
            live_off_pending: AtomicBool::new(false),
            scheduled_off_beat: std::array::from_fn(|_| AtomicU64::new(0)),
            map_generation_applied: AtomicU64::new(0),
            scheduled_release: std::array::from_fn(|_| AtomicU8::new(0)),
            scheduled_bypass: std::array::from_fn(|_| AtomicBool::new(false)),
            reset_applied: AtomicU64::new(0),
            panic_applied: AtomicU64::new(0),
            effects: EffectChain::new(),
            midi_effects: EffectChain::with_role(crate::effects::EffectRole::Midi),
            midi_held: super::midi_stage::StageKeys::new(),
            staged_routes: Mutex::new(StagedRoutes::default()),
            // Stereo at `MAX_BLOCK_FRAMES`, so neither grows on the audio
            // thread; a device with more than two output channels grows
            // them once.
            output: Stamped::new(crate::effects::MAX_BLOCK_FRAMES * 2),
            sidechain_tap: Stamped::new(crate::effects::MAX_BLOCK_FRAMES * 2),
            note_out: Stamped::new(crate::note_log::NOTE_LOG_ROOM),
            note_out_late: AtomicU32::new(0),
            group_out: Stamped::new(crate::note_log::NOTE_LOG_ROOM),
            group_midi_latency: AtomicU32::new(0),
            is_note_group: AtomicBool::new(false),
            group_notes_withheld: AtomicBool::new(false),
            outside_mix: AtomicBool::new(false),
            note_listeners: AtomicU32::new(0),
            last_cost_ns: AtomicU32::new(0),
            process_on_caller: AtomicBool::new(false),
            level_l_dbfs_bits: AtomicU32::new(f32::NEG_INFINITY.to_bits()),
            level_r_dbfs_bits: AtomicU32::new(f32::NEG_INFINITY.to_bits()),
            compensation: Mutex::new(super::stereo_delay::StereoDelay::with_capacity(
                MAX_COMPENSATION_SAMPLES,
            )),
            level_meter: Mutex::new(None),
            level_meter_rate: AtomicU32::new(0),
            level_lufs: AtomicF32::new(f32::NEG_INFINITY),
            level_dba: AtomicF32::new(f32::NEG_INFINITY),
            sidechain_wait: Mutex::new(super::stereo_delay::StereoDelay::new()),
            own_sound_wait: Mutex::new(super::stereo_delay::StereoDelay::new()),
            received_wait: Mutex::new(super::stereo_delay::StereoDelay::new()),
            instrument_cpu_load: AtomicF32::new(0.0),
            host: Default::default(),
            live_events: crate::live_events::LiveEventQueue::new(),
            readouts: Mutex::new(Arc::new(Default::default())),
            audio_guard: Default::default(),
            instrument_latency: AtomicU32::new(0),
            instrument_loads_files: AtomicBool::new(false),
            last_gain_l_bits: AtomicU32::new(f32::NAN.to_bits()),
            last_gain_r_bits: AtomicU32::new(f32::NAN.to_bits()),
            last_input_gain_l_bits: AtomicU32::new(f32::NAN.to_bits()),
            last_input_gain_r_bits: AtomicU32::new(f32::NAN.to_bits()),
            input: Published::new(None),
            hardware_out: Published::new(None),
            midi_out: Published::new(None),
            ping: Published::new(None),
            frozen: Published::new(None),
            frozen_mode: AtomicU8::new(FROZEN_NONE),
            frozen_blocks_played: AtomicU64::new(0),
            instrument_skipped: AtomicBool::new(false),
            group_chase_due: AtomicBool::new(false),
            sent_controllers: std::array::from_fn(|_| AtomicU16::new(CONTROLLER_UNSENT)),
            controller_override: std::array::from_fn(|_| {
                AtomicU64::new(crate::automation_override::NOT_OVERRIDDEN)
            }),
        })
    }

    /// Makes the next clip-bound automation evaluation re-send every
    /// controller: after a seek, a loop wrap, a reset or a new instrument,
    /// the instrument's controller state can no longer be assumed.
    pub(super) fn forget_sent_controllers(&self) {
        for cell in &self.sent_controllers {
            cell.store(CONTROLLER_UNSENT, Ordering::Relaxed);
        }
    }

    /// The instrument was replaced or restarted, so it holds nothing and knows no controller
    /// value: the MIDI effects stage forgets the keys it sent it, every line drops the notes held
    /// back for it, and the next automation pass re-sends each controller. Atomic requests only.
    fn forget_instrument_notes(&self) {
        self.midi_held.request_forget();
        for line in self.midi_held.delays.lines() {
            line.request_clear();
        }
        self.forget_sent_controllers();
    }

    /// GUI-side: binds (or clears, with `None`) this track's external
    /// input. Dropping the last handle to a capture joins its thread (up
    /// to one blocking read); that last handle always goes on the GUI
    /// thread (the published copy here, or `collect_retired`), never on
    /// the audio thread.
    pub fn set_input(&self, capture: Option<Arc<dyn crate::audio_input::InputCapture>>) {
        if let Some(old) = self.input_capture() {
            old.release();
        }
        self.input.publish(capture);
    }

    /// GUI: makes this Bus an Audio Output Bus on `out`'s slots (`None`: a plain Bus again).
    pub fn set_hardware_out(&self, out: Option<HardwareOut>) {
        self.hardware_out.publish_if_changed(out, |a, b| a == b);
    }

    /// GUI: makes this Bus a MIDI Output Bus sending to `target` (`None`: a plain Bus again).
    pub fn set_midi_out(&self, target: Option<Arc<MidiOutTarget>>) {
        self.midi_out.publish(target);
    }

    /// Tests: what the GUI last published as this Bus's hardware output and MIDI target.
    #[cfg(test)]
    pub(crate) fn hardware_targets(&self) -> (Option<HardwareOut>, bool) {
        (
            self.hardware_out.with_published(|out| *out),
            self.midi_out.with_published(|target| target.is_some()),
        )
    }

    /// GUI: starts (or, with `None`, ends) a latency measurement's pings on this Output Bus.
    pub fn set_ping(&self, ping: Option<Arc<Ping>>) {
        self.ping.publish(ping);
    }

    /// A clone of the current binding, for the GUI's own meter/status
    /// reads (the GUI's published copy; the audio thread has its own).
    pub fn input_capture(&self) -> Option<Arc<dyn crate::audio_input::InputCapture>> {
        self.input.with_published(|input| input.clone())
    }

    /// GUI-side: plays `frozen` instead of the track's plugins (`None`
    /// returns to them: the instrument is reset and its sounding clip notes
    /// chased again, the chain's slots reset, before their next block).
    pub fn set_frozen(&self, frozen: Option<FrozenAudio>) {
        self.frozen.publish(frozen);
    }

    /// Audio thread, at block start: installs whatever the GUI published
    /// since the last block (notes, input, frozen audio).
    pub(super) fn refresh_published(&self) {
        self.midi_notes.refresh();
        self.clip_schedule.refresh();
        self.input.refresh();
        self.hardware_out.refresh();
        self.midi_out.refresh();
        self.ping.refresh();
        if self.frozen.refresh() {
            let mode = self.frozen.current().map_or(FROZEN_NONE, |frozen| {
                match frozen.as_ref().as_ref().map(FrozenAudio::tap) {
                    Some(TapPoint::Dry) => FROZEN_DRY,
                    Some(TapPoint::Wet) => FROZEN_WET,
                    _ => FROZEN_NONE,
                }
            });
            self.frozen_mode.store(mode, Ordering::Relaxed);
        }
    }

    pub(super) fn frozen_mode(&self) -> u8 {
        self.frozen_mode.load(Ordering::Relaxed)
    }

    /// The instrument's latency as compensation counts it, the MIDI effects' included (their
    /// notes reach the instrument that much later): a frozen track plays a file with none.
    /// A member of a Group adds the Group's MIDI chain; the Group adds its own to nothing.
    pub(super) fn instrument_latency_in_use(&self) -> u32 {
        if self.frozen_mode() != FROZEN_NONE {
            return 0;
        }
        let own_midi = if self.is_note_group.load(Ordering::Relaxed) {
            0
        } else {
            self.midi_effects.total_latency_samples()
        };
        self.instrument_latency()
            .saturating_add(own_midi)
            .saturating_add(self.group_midi_latency.load(Ordering::Relaxed))
    }

    /// `plan_routing`, each block: the latency of the MIDI chain of the Group whose output this
    /// instrument plays (0: none), and whether this track is a Group.
    pub(super) fn set_note_link(&self, group_midi_latency: u32, is_group: bool) {
        self.group_midi_latency
            .store(group_midi_latency, Ordering::Relaxed);
        self.is_note_group.store(is_group, Ordering::Relaxed);
    }

    /// The latency of the Group's MIDI chain this instrument plays behind, as the last block
    /// found it (0: none): what its own latency includes for it, and what its own notes wait.
    pub(super) fn group_midi_latency(&self) -> u32 {
        self.group_midi_latency.load(Ordering::Relaxed)
    }

    /// GUI: whether a Groovebox Play has taken this instrument, so it plays none of its Group's
    /// MIDI chain output (`SlimphonicApp::publish_midi_notes`).
    pub fn set_group_notes_withheld(&self, withheld: bool) {
        self.group_notes_withheld.store(withheld, Ordering::Relaxed);
    }

    pub(crate) fn group_notes_withheld(&self) -> bool {
        self.group_notes_withheld.load(Ordering::Relaxed)
    }

    /// Ends the keys this instrument holds from its Group's output, each lit key cleared: an off
    /// at frame 0 into `instrument` (`None`: only forgotten) for each whose note went around
    /// this track's MIDI chain, flagged `BYPASS | GROUP` so it goes around again, and, with
    /// `through`, for each that went through it too. Without `through` those are left to the
    /// force-end of the chain's own keys, the off its output holds. `instrument` is the
    /// instrument, or the stage's input while the chain runs; the caller holds the instrument.
    pub(super) fn end_group_keys(
        &self,
        mut instrument: Option<&mut dyn Instrument>,
        through: bool,
    ) {
        use crate::note_log::{self, TapEvent};
        self.midi_held.end_group_keys(|channel, key, around| {
            if let Some(instrument) = instrument.as_deref_mut().filter(|_| around || through) {
                let flags = if around {
                    TapEvent::BYPASS | TapEvent::GROUP
                } else {
                    0
                };
                note_log::send_flagged(instrument, flags, |sink| {
                    TapEvent::release(channel, key).replay(sink, false)
                });
            }
            self.mark_note_off(key);
            // The off by key ends the member's own clip note on it too; it restarts.
            self.note_live_off_sent(key, 0);
        });
    }

    /// What this track adds on its own to the latency of its path: the
    /// instrument and the chain, less what a frozen file replaces, plus the hardware return's.
    pub(super) fn own_latency(&self) -> u32 {
        let return_latency = self.return_latency.load(Ordering::Relaxed);
        match self.frozen_mode() {
            FROZEN_WET => return_latency,
            _ => self
                .instrument_latency_in_use()
                .saturating_add(self.effects.total_latency_samples())
                .saturating_add(return_latency),
        }
    }

    /// Both effect chains, the audio chain first: what every walk over "each
    /// effect slot of the track" goes through (each chain says its `role`).
    /// The sidechain taps and an Output Bus's strip stay on the audio chain
    /// alone: the MIDI chain makes no audio. Its latency counts as the
    /// instrument's (`instrument_latency_in_use`).
    pub fn effect_chains(&self) -> [&EffectChain; 2] {
        [&self.effects, &self.midi_effects]
    }

    /// The chain whose slots are loaded as `role`.
    pub fn effect_chain(&self, role: crate::effects::EffectRole) -> &EffectChain {
        match role {
            crate::effects::EffectRole::Audio => &self.effects,
            crate::effects::EffectRole::Midi => &self.midi_effects,
        }
    }

    /// Every slot on either chain as the GUI last edited them, the audio
    /// chain's first. GUI thread.
    pub fn effect_slots(&self) -> Vec<std::sync::Arc<crate::effects::EffectSlot>> {
        let mut slots = self.effects.snapshot();
        slots.extend(self.midi_effects.snapshot());
        slots
    }

    /// The slot `slot_id` on either chain (ids are unique across chains). GUI
    /// thread.
    pub fn find_effect_slot(
        &self,
        slot_id: u64,
    ) -> Option<std::sync::Arc<crate::effects::EffectSlot>> {
        self.effect_chains()
            .into_iter()
            .find_map(|chain| chain.find(slot_id))
    }

    /// Audio thread: `f` on the slot `slot_id` of either chain, `try_lock`
    /// only (`EffectChain::with_audio_slot`).
    pub fn with_audio_effect_slot<R>(
        &self,
        slot_id: u64,
        f: impl FnOnce(&crate::effects::EffectSlot) -> R,
    ) -> Option<R> {
        let mut f = Some(f);
        self.effect_chains().into_iter().find_map(|chain| {
            chain.with_audio_slot(slot_id, |slot| (f.take().expect("called once"))(slot))
        })
    }

    /// GUI, once per frame: drops the values the audio thread replaced.
    pub fn collect_retired(&self) {
        self.midi_notes.collect_retired();
        self.clip_schedule.collect_retired();
        self.input.collect_retired();
        self.hardware_out.collect_retired();
        self.midi_out.collect_retired();
        self.ping.collect_retired();
        self.frozen.collect_retired();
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
        self.active_notes
            .get(note as usize)
            .map(|c| c.load(Ordering::Relaxed))
            .unwrap_or(false)
    }

    /// Freezes the note-off deadline for `note` — see `scheduled_off_sample`.
    pub(super) fn schedule_note_off(
        &self,
        note: u8,
        due_at_sample: i64,
        due_at_beat: f64,
        release_velocity: u8,
        bypass: bool,
    ) {
        if let Some(cell) = self.scheduled_off_sample.get(note as usize) {
            cell.store(due_at_sample, Ordering::Relaxed);
        }
        if let Some(cell) = self.scheduled_off_beat.get(note as usize) {
            cell.store(due_at_beat.to_bits(), Ordering::Relaxed);
        }
        if let Some(cell) = self.scheduled_release.get(note as usize) {
            cell.store(release_velocity, Ordering::Relaxed);
        }
        if let Some(cell) = self.scheduled_bypass.get(note as usize) {
            cell.store(bypass, Ordering::Relaxed);
        }
    }
    /// Whether the note scheduled on `note` bypasses the MIDI effects; read before the
    /// deadline is cleared or booked over.
    pub(super) fn scheduled_bypass(&self, note: u8) -> bool {
        self.scheduled_bypass
            .get(note as usize)
            .is_some_and(|c| c.load(Ordering::Relaxed))
    }
    pub(super) fn scheduled_release_velocity(&self, note: u8) -> u8 {
        self.scheduled_release
            .get(note as usize)
            .map(|c| c.load(Ordering::Relaxed))
            .unwrap_or(0)
    }
    pub(super) fn clear_scheduled_note_off(&self, note: u8) {
        if let Some(cell) = self.scheduled_off_sample.get(note as usize) {
            cell.store(i64::MAX, Ordering::Relaxed);
        }
    }
    /// Scales every frozen note-off deadline by `ratio` (old tempo over
    /// new): a tempo change rescales the playhead the same way, keeping
    /// the beat position, so each sounding note still ends on its beat.
    pub(super) fn rescale_note_off_deadlines(&self, ratio: f64) {
        for cell in &self.scheduled_off_sample {
            let due = cell.load(Ordering::Relaxed);
            if due != i64::MAX {
                cell.store((due as f64 * ratio).round() as i64, Ordering::Relaxed);
            }
        }
    }
    /// Puts every frozen note-off deadline back on its beat under `song`'s map.
    pub(super) fn remap_note_off_deadlines(&self, song: &SongClock) {
        for (cell, beat) in self
            .scheduled_off_sample
            .iter()
            .zip(&self.scheduled_off_beat)
        {
            if cell.load(Ordering::Relaxed) != i64::MAX {
                let beat = f64::from_bits(beat.load(Ordering::Relaxed));
                cell.store(song.frame_at_beat(beat), Ordering::Relaxed);
            }
        }
    }
    /// Whether a note of this track's own clips holds `note` (an off is booked for it).
    pub(super) fn own_note_holds(&self, note: u8) -> bool {
        self.scheduled_note_off_sample(note) < i64::MAX
    }

    /// An off reached the instrument for `note` at block frame `offset`, the latest of the
    /// block's: `schedule_segment` starts or restarts a clip note on the key behind it.
    pub(super) fn note_live_off_sent(&self, note: u8, offset: u32) {
        if let Some(cell) = self.live_off_at.get(note as usize) {
            let seen = cell.load(Ordering::Relaxed);
            if seen == NO_LIVE_OFF || offset > seen {
                cell.store(offset, Ordering::Relaxed);
            }
            self.live_off_pending.store(true, Ordering::Relaxed);
        }
    }

    /// The block frame a live note-off for `note` was sent at in this block, if one was.
    pub(super) fn live_off_frame(&self, note: u8) -> Option<u32> {
        let at = self.live_off_at.get(note as usize)?.load(Ordering::Relaxed);
        (at != NO_LIVE_OFF).then_some(at)
    }

    /// The block's live releases are settled; forgets them.
    pub(super) fn clear_live_offs(&self) {
        if self.live_off_pending.swap(false, Ordering::Relaxed) {
            for cell in &self.live_off_at {
                cell.store(NO_LIVE_OFF, Ordering::Relaxed);
            }
        }
    }

    pub(super) fn scheduled_note_off_sample(&self, note: u8) -> i64 {
        self.scheduled_off_sample
            .get(note as usize)
            .map(|c| c.load(Ordering::Relaxed))
            .unwrap_or(i64::MAX)
    }

    /// The instrument's peak CPU load since the last call; resets it.
    pub fn take_instrument_cpu_load_peak_percent(&self) -> f32 {
        self.instrument_cpu_load.swap(0.0)
    }

    /// Post-fader left-channel peak level in dBFS from the latest block.
    pub fn level_l_dbfs(&self) -> f32 {
        load_f32(&self.level_l_dbfs_bits)
    }

    /// Post-fader right-channel peak level in dBFS from the latest block.
    pub fn level_r_dbfs(&self) -> f32 {
        load_f32(&self.level_r_dbfs_bits)
    }

    pub fn set_input_gain(&self, v: f32) {
        self.input_gain_control.value.set(v);
    }
    pub fn set_input_pan(&self, v: f32) {
        self.input_pan_control.value.set(v);
    }
    /// Live Input gain (0..`VOLUME_MAX`) / Input pan (0..100, 50 = center).
    pub fn input_gain(&self) -> f32 {
        self.input_gain_control.value.get()
    }
    pub fn input_pan(&self) -> f32 {
        self.input_pan_control.value.get()
    }
    pub fn set_output_gain(&self, v: f32) {
        self.volume_control.value.set(v);
    }
    pub fn set_pan(&self, v: f32) {
        self.pan_control.value.set(v);
    }

    /// Live Volume (0..`VOLUME_MAX`) / Pan (0..100, 50 = center) values.
    pub fn output_gain(&self) -> f32 {
        self.volume_control.value.get()
    }
    pub fn pan(&self) -> f32 {
        self.pan_control.value.get()
    }

    pub fn id(&self) -> u64 {
        self.id
    }
    pub fn set_muted(&self, m: bool) {
        self.muted.store(m, Ordering::Relaxed);
    }

    pub fn set_drain_monitor(&self, drain: bool) {
        self.drain_monitor.store(drain, Ordering::Relaxed);
    }

    pub fn set_return_latency(&self, frames: u32) {
        self.return_latency.store(frames, Ordering::Relaxed);
    }

    #[cfg_attr(not(test), allow(dead_code))] // the session tests read what was published
    pub fn return_latency(&self) -> u32 {
        self.return_latency.load(Ordering::Relaxed)
    }

    pub fn drains_monitor(&self) -> bool {
        self.drain_monitor.load(Ordering::Relaxed)
    }

    /// Whether the engine skips this track's plugins (muted, or silenced
    /// by a solo elsewhere).
    pub fn is_muted(&self) -> bool {
        self.muted.load(Ordering::Relaxed)
    }

    /// Stages the tracks this one feeds (each with a 0..100 gain); they
    /// reach the audio thread with the next `AudioEngine::commit_routes`
    /// or track-list edit.
    pub fn set_route_targets(&self, targets: Vec<(Arc<TrackHandle>, f32)>) {
        self.staged_routes.lock_ignore_poison().to_tracks = targets
            .iter()
            .map(|(t, gain)| (Arc::downgrade(t), *gain))
            .collect();
    }

    /// Copies this block's log into `scratch` (cleared first; no
    /// allocation once `scratch` has `NOTE_LOG_ROOM`) and returns how late
    /// its notes are against the song (`note_log_lateness`). `None` when the
    /// track did not write its log this block (muted, unlistened, skipped or
    /// busy): the receiver gets no notes, and a note it began must end.
    pub(super) fn copy_note_log(
        &self,
        serial: u64,
        scratch: &mut Vec<crate::note_log::TapEvent>,
        counters: &DropoutCounters,
    ) -> Option<u32> {
        let copied = self.note_out.read(serial, counters, |log| {
            scratch.clear();
            scratch.extend_from_slice(log);
            self.note_out_late.load(Ordering::Relaxed)
        });
        match copied {
            Read::Fresh(late) => Some(late),
            _ => None,
        }
    }

    /// How late this block's logged notes are against the song, the one number true for every
    /// note in the log: the MIDI chain each went through. `own_chain`: this track's runs (its
    /// chain output and the notes going around it, held back as long, `StageDelays::bypass`);
    /// `in_group`: it plays its Group's chain output (that output and its own notes, held back
    /// as long, `StageDelays::own`). Force-ends at frame 0 end sound and carry no time. Unlike
    /// `instrument_latency_in_use`, frozen or not: a listener's notes run through the chain.
    pub(super) fn note_log_lateness(&self, own_chain: bool, in_group: bool) -> u32 {
        let own = if own_chain {
            self.midi_effects.total_latency_samples()
        } else {
            0
        };
        let group = if in_group {
            self.group_midi_latency()
        } else {
            0
        };
        own.saturating_add(group)
    }

    /// Stores the log's lateness for this block, before the log is marked.
    pub(super) fn set_note_log_lateness(&self, late: u32) {
        self.note_out_late.store(late, Ordering::Relaxed);
    }

    /// GUI: whether this track skips its output stage (a Reference track).
    pub fn set_outside_mix(&self, v: bool) {
        self.outside_mix.store(v, Ordering::Relaxed);
    }

    pub(super) fn outside_mix(&self) -> bool {
        self.outside_mix.load(Ordering::Relaxed)
    }

    /// GUI, once per frame: a Reference (`want`) has a loudness meter for `sample_rate`, any
    /// other track has none. A stale or surplus meter is freed here, on the GUI thread. Takes
    /// the lock only when something changes.
    pub fn sync_level_meter(&self, want: bool, sample_rate: u32) {
        let wanted_rate = if want { sample_rate } else { 0 };
        if self.level_meter_rate.load(Ordering::Relaxed) == wanted_rate {
            return;
        }
        let fresh = want.then(|| crate::metering::LevelMeter::new(2, sample_rate));
        let stale = std::mem::replace(&mut *self.level_meter.lock_ignore_poison(), fresh);
        drop(stale);
        self.level_meter_rate.store(wanted_rate, Ordering::Relaxed);
        self.level_lufs.set(f32::NEG_INFINITY);
        self.level_dba.set(f32::NEG_INFINITY);
    }

    /// Whether the Reference meter is built.
    #[cfg(test)]
    pub fn has_level_meter(&self) -> bool {
        self.level_meter_rate.load(Ordering::Relaxed) != 0
    }

    /// The Reference meter's short-term LUFS and dB(A), `-inf` while it has none.
    pub fn level_lufs(&self) -> f32 {
        self.level_lufs.get()
    }

    pub fn level_dba(&self) -> f32 {
        self.level_dba.get()
    }

    /// Feeds one block of the final output to the Reference meter; a miss skips it. Only a
    /// Reference (`outside_mix`) so much as tries the lock.
    pub(super) fn push_level_meter(&self, block: &[f32], channels: usize) {
        if !self.outside_mix() {
            return;
        }
        if let Ok(mut guard) = self.level_meter.try_lock_ignore_poison() {
            if let Some(meter) = guard.as_mut() {
                meter.push(block, channels);
                self.level_lufs.set(meter.short_term_lufs());
                self.level_dba.set(meter.dba());
            }
        }
    }

    /// How many effect slots take this track's notes (GUI-maintained).
    pub fn note_listeners(&self) -> u32 {
        self.note_listeners.load(Ordering::Relaxed)
    }

    pub fn set_note_listeners(&self, n: u32) {
        self.note_listeners.store(n, Ordering::Relaxed);
    }

    /// GUI: keeps this track's render on the callback thread (or releases it).
    pub fn set_process_on_caller(&self, keep: bool) {
        self.process_on_caller.store(keep, Ordering::Release);
    }

    pub fn process_on_caller(&self) -> bool {
        self.process_on_caller.load(Ordering::Acquire)
    }

    /// Stages the Group whose notes this instrument plays after the Group's MIDI chain (one of
    /// the Group's first `MAX_MIDI_DESTINATION` instruments), or none; it reaches the audio
    /// thread with the next `commit_routes`.
    pub fn set_note_group(&self, group: Option<&Arc<TrackHandle>>) {
        self.staged_routes.lock_ignore_poison().note_group = group.map(Arc::downgrade);
    }

    /// Stages whether this track is a Group: its MIDI chain shapes the notes its members play,
    /// so its latency never counts toward the Group's own audio, with or without members.
    pub fn set_is_group(&self, is_group: bool) {
        self.staged_routes.lock_ignore_poison().is_group = is_group;
    }

    /// Tests: the id of the Group whose notes this track is staged to play.
    #[cfg(test)]
    pub(crate) fn staged_note_group(&self) -> Option<u64> {
        let staged = self.staged_routes.lock_ignore_poison();
        staged.note_group.as_ref()?.upgrade().map(|g| g.id)
    }

    /// Whether this track's MIDI effects chain takes its notes: it holds a slot and is on.
    /// The one rule both threads use (`midi_stage::runs`), so the session sends a Group's
    /// notes to the Group exactly when the audio thread runs its chain.
    pub fn midi_effects_run(&self) -> bool {
        super::midi_stage::runs(&self.midi_effects)
    }

    /// Stages whether this track also goes straight to Master.
    pub fn set_routes_to_master(&self, v: bool) {
        self.staged_routes.lock_ignore_poison().to_master = v;
    }

    /// Whether the staged routes include the direct edge to Master.
    #[cfg(test)]
    pub(crate) fn stages_master_edge(&self) -> bool {
        self.staged_routes.lock_ignore_poison().to_master
    }

    /// Tests: the staged connections as `(track id, gain)` in order, the Master edge and its gain.
    #[cfg(test)]
    pub(crate) fn staged_edges(&self) -> (Vec<(u64, f32)>, bool, f32) {
        let staged = self.staged_routes.lock_ignore_poison();
        let to = staged.to_tracks.iter();
        let to = to.filter_map(|(t, g)| Some((t.upgrade()?.id, *g)));
        (to.collect(), staged.to_master, staged.master_gain)
    }

    /// Stages the Input Bus this Output Bus returns to through the hardware; it reaches the
    /// audio thread with the next `commit_routes`.
    pub fn set_returns_to(&self, input_bus: Option<u64>) {
        self.staged_routes.lock_ignore_poison().returns_to = input_bus;
    }

    /// Stages the direct-to-master connection's 0..100 gain.
    pub fn set_master_gain(&self, v: f32) {
        self.staged_routes.lock_ignore_poison().master_gain = v;
    }

    /// Called every GUI frame; publishes only when the list changed.
    #[cfg(test)]
    pub fn set_midi_notes(&self, notes: Vec<PlacedMidiNote>) {
        self.set_curved_notes(notes.into_iter().map(CurvedNote::plain).collect());
    }

    /// `set_midi_notes` with each note's mid-note expression curves.
    #[cfg(test)]
    pub fn set_curved_notes(&self, notes: Vec<CurvedNote>) {
        self.publish_curved_notes(0, || notes);
    }

    /// Publishes `build()` unless it equals what is published. A nonzero `key` names
    /// everything `build` reads: the same key as the last call skips `build` too, so a frame
    /// where nothing changed costs one comparison. Key 0 always builds.
    pub fn publish_curved_notes(&self, key: u64, build: impl FnOnce() -> Vec<CurvedNote>) {
        let mut last = self.last_curved_notes.lock_ignore_poison();
        if key != 0 && last.0 == key {
            return;
        }
        let notes = build();
        last.0 = key;
        if last.1 == notes {
            return;
        }
        self.midi_notes.publish(PlacedNotes::new(notes.clone()));
        last.1 = notes;
    }

    /// Called every GUI frame; publishes only when the schedule changed.
    pub fn set_clip_schedule(&self, schedule: ClipSchedule) {
        self.clip_schedule
            .publish_if_changed(schedule, |a, b| a == b);
    }

    /// `set_clip_schedule` of `build()`, unless the nonzero `key` (everything `build` reads)
    /// is the one of the last call: then `build` is skipped too. Key 0 always builds.
    pub fn publish_clip_schedule(&self, key: u64, build: impl FnOnce() -> ClipSchedule) {
        let mut last = self.last_clip_schedule_key.lock_ignore_poison();
        if key != 0 && *last == key {
            return;
        }
        *last = key;
        self.set_clip_schedule(build());
    }

    /// Tests: the notes last published.
    #[cfg(test)]
    pub fn published_curved_notes(&self) -> Vec<CurvedNote> {
        self.last_curved_notes.lock_ignore_poison().1.clone()
    }

    /// Tests: the schedule last published.
    #[cfg(test)]
    pub fn published_clip_schedule(&self) -> ClipSchedule {
        self.clip_schedule
            .with_published(|schedule| schedule.clone())
    }

    /// Loads a plugin of any host format that is not yet split: its main-thread half and facts
    /// are taken here, then `install_instrument`; `None` empties the slot.
    pub fn set_instrument(&self, instrument: Option<Box<dyn Instrument>>) {
        match instrument {
            Some(mut instrument) => {
                let (native_gui, facts) = crate::plugin_source::detach_instrument(&mut instrument);
                self.install_instrument(Some(instrument), native_gui, facts);
            }
            None => {
                self.install_instrument(None, None, crate::plugin_source::PluginFacts::default())
            }
        }
    }

    /// The only place `instrument`/`native_gui` are replaced, for a plugin whose main-thread
    /// half and facts are already taken (`PluginSource::instantiate_instrument`). The new
    /// instrument's main-thread half moves into `native_gui` before the instrument itself
    /// becomes visible to the audio thread; the old halves are dropped last, outside both
    /// locks, and whichever goes last destroys the plugin (`clap_host::ClapPluginCore`).
    pub fn install_instrument(
        &self,
        instrument: Option<Box<dyn Instrument>>,
        mut native_gui: Option<Box<dyn crate::plugin_gui::NativeGui>>,
        facts: crate::plugin_source::PluginFacts,
    ) {
        let latency = native_gui.as_mut().map_or(0, |gui| gui.query_latency());
        // Before the instrument is published, so compensation never sees it
        // with the old instrument's latency for longer than one block.
        self.instrument_latency.store(
            clamp_plugin_latency(latency, "Instrument"),
            Ordering::Relaxed,
        );
        let old_gui = self.host.replace_native_gui(native_gui);
        let old_instrument = {
            let mut guard = self.instrument.lock_structural();
            // Holding `instrument`, this thread is the queue's consumer —
            // stale live events must not reach the new instrument.
            self.live_events.discard_all();
            // Under the lock, so no block sends to the new instrument
            // believing it already has the old one's controller values.
            self.forget_sent_controllers();
            self.forget_instrument_notes();
            std::mem::replace(&mut *guard, instrument)
        };
        *self.readouts.lock_ignore_poison() = facts.readouts;
        self.instrument_loads_files
            .store(facts.loads_files, Ordering::Relaxed);
        drop(old_gui);
        drop(old_instrument);
    }

    /// The Sampler's playhead as of the last rendered block, `None` when
    /// no voice is active: atomics behind a GUI-side lock the audio thread never takes.
    pub fn sampler_playhead(&self) -> Option<f32> {
        self.readouts.lock_ignore_poison().sampler_playhead()
    }

    /// Slim Luthier's voices and CPU budget as of the last rendered
    /// block; `None` for any other instrument: atomics behind a GUI-side lock the audio
    /// thread never takes.
    pub fn luthier_readouts(&self) -> Option<crate::plugin_readouts::LuthierReadout> {
        self.readouts.lock_ignore_poison().luthier()
    }

    // kept for a future Browser preset drop (Bram, 2026-10-18)
    #[allow(dead_code)]
    /// See `instrument_loads_files`.
    pub fn instrument_loads_files(&self) -> bool {
        self.instrument_loads_files.load(Ordering::Relaxed)
    }

    /// The instrument's note names (`NativeGui::note_names`), cached on its main-thread half;
    /// never touches `instrument`.
    pub fn note_names_cached(&self) -> Vec<crate::clap_host::ClapNoteNameEntry> {
        self.with_native_gui_mut(|gui| gui.note_names())
            .unwrap_or_default()
    }

    /// Why the instrument's own process stopped (`NativeGui::failure`): it is silent until it
    /// is restarted. `None` while it runs, and for an instrument in the app's process.
    pub fn instrument_failure(&self) -> Option<crate::plugin_gui::PluginFailure> {
        self.host.failure()
    }

    /// Whether the instrument's own process left a request unanswered
    /// (`NativeGui::not_responding`); it plays on.
    pub fn instrument_not_responding(&self) -> bool {
        self.host.not_responding()
    }

    /// Whether the instrument runs in a host child.
    pub fn instrument_sandboxed(&self) -> bool {
        self.host.sandboxed()
    }

    /// The instrument's latency as the audio thread reads it.
    pub fn instrument_latency(&self) -> u32 {
        self.instrument_latency.load(Ordering::Relaxed)
    }

    /// See `AudioEngine::reactivate_plugins`: re-activates the instrument
    /// at `rate`, standing in for the audio thread (no stream runs), then
    /// re-queries its latency. `false` if the plugin refused.
    pub fn reactivate_instrument(&self, rate: u32) -> bool {
        let ok = crate::lock::as_audio_thread(|| {
            let Ok(mut slot) = self.instrument.try_lock_audio() else {
                return false;
            };
            slot.as_mut()
                .is_none_or(|instrument| instrument.reactivate(rate))
        });
        let followed = self
            .host
            .with_native_gui_mut(|gui| gui.follow_sample_rate(rate));
        if let Some(latency) = self.host.query_latency() {
            self.instrument_latency.store(
                clamp_plugin_latency(latency, "Instrument"),
                Ordering::Relaxed,
            );
        }
        ok && followed.unwrap_or(true)
    }

    /// Main thread: the instrument's restart, as `EffectSlot::
    /// service_restart` does for an effect; its new latency is stored for
    /// delay compensation.
    pub fn service_instrument_restart(
        &self,
        heartbeat: Option<&AtomicU64>,
    ) -> Option<crate::plugin_gui::RestartReport> {
        let report = self.host.service_restart(&self.instrument, heartbeat)?;
        self.follow_instrument_restart(report)
    }

    /// Main thread, Export: puts the instrument in its offline render mode
    /// or back, as `EffectSlot::set_render_offline` does for an effect.
    /// Returns whether it can only run in real time.
    pub fn set_render_offline(&self, offline: bool, heartbeat: Option<&AtomicU64>) -> bool {
        let Some(switch) = self
            .host
            .set_render_offline(&self.instrument, offline, heartbeat)
        else {
            return false;
        };
        if let Some(report) = switch.restart {
            self.follow_instrument_restart(report);
        }
        switch.hard_realtime
    }

    /// Stores a finished restart's latency for delay compensation.
    pub(super) fn follow_instrument_restart(
        &self,
        report: crate::plugin_gui::RestartReport,
    ) -> Option<crate::plugin_gui::RestartReport> {
        if report != crate::plugin_gui::RestartReport::GaveUp {
            self.forget_instrument_notes();
        }
        let Some((latency, _)) = crate::plugin_host::settled(report) else {
            return Some(report);
        };
        self.instrument_latency.store(
            clamp_plugin_latency(latency, "Instrument"),
            Ordering::Relaxed,
        );
        Some(report)
    }

    pub fn refresh_instrument_latency(&self) {
        if let Some(latency) = self.host.tick() {
            self.instrument_latency.store(
                clamp_plugin_latency(latency, "Instrument"),
                Ordering::Relaxed,
            );
        }
    }

    /// The one live-event entry (MIDI thread or GUI), never locks `instrument`: lights or
    /// unlights a note's key at once, takes a controller over from clip-bound automation, and
    /// queues the event for the audio thread tagged with its recordable device (`source`).
    pub fn push_live(&self, event: LiveEvent, source: LiveSource) {
        match event {
            LiveEvent::NoteOn { note, .. } => self.mark_note_on(note),
            LiveEvent::NoteOff { note, .. } | LiveEvent::NoteOffVelocity { note, .. } => {
                self.mark_note_off(note)
            }
            LiveEvent::PitchBend(_) => self.controller_override[CONTROLLER_SLOTS - 1]
                .store(crate::automation_override::current(), Ordering::Relaxed),
            LiveEvent::ControlChange { cc, .. } => self.controller_override[(cc & 0x7f) as usize]
                .store(crate::automation_override::current(), Ordering::Relaxed),
            LiveEvent::NoteExpression { .. } => {}
        }
        self.live_events.push_from(event, source);
    }

    /// An untagged live note-on on channel 0 (the GUI's keys and auditions).
    pub fn note_on(&self, note: u8, velocity: u8) {
        self.push_live(LiveEvent::note_on(note, velocity, 0), LiveSource::NONE);
    }

    /// An untagged live note-off on channel 0.
    pub fn note_off(&self, note: u8) {
        self.push_live(LiveEvent::note_off(note, 0), LiveSource::NONE);
    }

    /// Test hook: the oldest live event not yet drained by the callback.
    #[cfg(test)]
    pub(crate) fn pop_live_event(&self) -> Option<LiveEvent> {
        self.live_events.pop()
    }

    /// Test hook: the oldest live event with its source.
    #[cfg(test)]
    pub(crate) fn pop_live_event_timed(&self) -> Option<(LiveEvent, u64, LiveSource)> {
        self.live_events.pop_timed()
    }

    /// Audio thread, for a track not rendered this block: see
    /// `Instrument::deliver_pending_params` (the chain's slots get theirs from
    /// `EffectChain::sit_out_block`). A busy lock retries next block.
    pub(super) fn deliver_instrument_params(&self) {
        if let Ok(mut slot) = self.instrument.try_lock_audio() {
            if let Some(instrument) = slot.as_mut() {
                instrument.deliver_pending_params();
            }
        }
    }

    /// Audio thread, the one place a block settles a track's live ring, always called while
    /// holding the instrument lock (the ring's single consumer; a missed lock simply does not
    /// call it, so the keys stay queued). `instrument` is the slot's, `None` for a track with
    /// no instrument. `Play` and `ReleasesOnly` with no instrument only capture.
    // Inlined so the per-block Play path costs what the direct drain call did.
    #[inline(always)]
    pub(super) fn consume_live(
        &self,
        fate: LiveFate,
        instrument: Option<&mut dyn Instrument>,
        timing: &crate::live_events::LiveTiming,
        capture: &crate::live_events::BlockCapture,
        dropouts: &DropoutCounters,
    ) {
        match (fate, instrument) {
            (LiveFate::Play, Some(instrument)) => {
                self.drain_live_events(instrument, timing, capture, dropouts)
            }
            (LiveFate::ReleasesOnly, Some(instrument)) => {
                self.drain_live_events_filtered(instrument, timing, capture, dropouts, true)
            }
            (LiveFate::Discard, sink) => {
                self.live_events.discard_all();
                self.midi_held.delays.hold.release_into(sink);
            }
            // Dates every queued event for the recorder and plays it nowhere.
            (LiveFate::CaptureOnly | LiveFate::Play | LiveFate::ReleasesOnly, _) => {
                while let Some((event, t_ns, source)) = self.live_events.pop_timed() {
                    capture.capture(event, source, self.id, timing.offset(t_ns));
                }
            }
        }
    }

    /// Hands every queued live event to `instrument`, each at the offset
    /// `timing` gives its arrival time (a fixed one-block delay, see
    /// `LiveTiming`) — the audio thread's own per-block step, also used by
    /// `render_for_test`. A live note-on the block's rule holds back
    /// (`BlockCapture::hold_frames`) comes out later; `dropouts` counts what its line refuses.
    pub(crate) fn drain_live_events(
        &self,
        instrument: &mut dyn Instrument,
        timing: &crate::live_events::LiveTiming,
        capture: &crate::live_events::BlockCapture,
        dropouts: &DropoutCounters,
    ) {
        self.drain_live_events_filtered(instrument, timing, capture, dropouts, false);
    }

    /// `drain_live_events`; with `releases_only` (a muted track) every event still reaches
    /// `capture` but only note-offs reach the instrument, at once, so a note held before the
    /// mute ends and nothing queued fires on unmute.
    ///
    /// The one place the live hold acts (`midi_stage::LiveHold`): while it is engaged (a rule
    /// this block, or notes still held) every event goes through its line, in one pass a block
    /// even with no new event, so a held note sounds on its due frame; otherwise each goes out
    /// at once. A source with no device (the piano roll's keys, a pad, a clip played alone) is
    /// never held. The recorder gets every event at its arrival, before the line.
    fn drain_live_events_filtered(
        &self,
        instrument: &mut dyn Instrument,
        timing: &crate::live_events::LiveTiming,
        capture: &crate::live_events::BlockCapture,
        dropouts: &DropoutCounters,
        releases_only: bool,
    ) {
        let hold = &self.midi_held.delays.hold;
        if releases_only || !hold.engaged(capture.holds()) {
            while let Some((tap, _)) = self.pop_live_tap(timing, capture) {
                hold.sent_at_once(&tap);
                if releases_only && tap.kind != crate::note_log::TapKind::NoteOff {
                    continue;
                }
                if !releases_only {
                    self.note_live_off_if_off(&tap);
                }
                tap.send(instrument);
            }
            return;
        }
        let block = super::midi_stage::LineBlock {
            start: capture.frame_clock,
            frames: timing.frames,
            // Every event here is live, which a seek keeps.
            seeked: false,
        };
        hold.line.pass_with(
            &block,
            dropouts,
            |push| {
                while let Some((tap, source)) = self.pop_live_tap(timing, capture) {
                    // A latch release's off is timed as the press that replaced its chord.
                    let ruled = match tap.kind {
                        crate::note_log::TapKind::NoteOn => source.device != 0,
                        crate::note_log::TapKind::NoteOff => source.latch_release,
                        _ => false,
                    };
                    let held = ruled.then(|| capture.hold_frames(tap.offset_frames));
                    hold.push(push, tap, held, block.start);
                }
            },
            |event| {
                self.note_live_off_if_off(&event);
                event.send(instrument)
            },
        );
    }

    fn note_live_off_if_off(&self, tap: &crate::note_log::TapEvent) {
        if tap.kind == crate::note_log::TapKind::NoteOff {
            self.note_live_off_sent(tap.key, tap.offset_frames);
        }
    }

    /// The next queued live event, dated by `timing` and handed to `capture` at its arrival,
    /// as a `TapEvent` with its source's flags.
    fn pop_live_tap(
        &self,
        timing: &crate::live_events::LiveTiming,
        capture: &crate::live_events::BlockCapture,
    ) -> Option<(crate::note_log::TapEvent, LiveSource)> {
        let (event, t_ns, source) = self.live_events.pop_timed()?;
        let offset = timing.offset(t_ns);
        capture.capture(event, source, self.id, offset);
        // The producer already latched `controller_override`, so the clip-bound lane stays
        // quiet for the rest of the pass; forgetting its last send makes it re-assert once
        // that ends.
        match event {
            LiveEvent::PitchBend(_) => self.sent_controllers[CONTROLLER_SLOTS - 1]
                .store(CONTROLLER_UNSENT, Ordering::Relaxed),
            LiveEvent::ControlChange { cc, .. } => self.sent_controllers[(cc & 0x7f) as usize]
                .store(CONTROLLER_UNSENT, Ordering::Relaxed),
            _ => {}
        }
        Some((event.tap(offset, source.tap_flags()), source))
    }

    /// Hard-silences `instrument` (release tails included) and forgets
    /// every sounding and scheduled note: transport Stop and app shutdown.
    /// `reset` first (the queued live events are discarded too), then an
    /// explicit note-off per held note (a lone choke event failed to
    /// silence Vital). The caller holds `instrument`, which makes it the
    /// live-event queue's consumer.
    pub(super) fn apply_reset(&self, instrument: &mut dyn Instrument) {
        self.live_events.discard_all();
        self.reset_sounding(instrument);
    }

    /// `apply_reset` keeping the queued live events, for a track back from sitting out: a
    /// key pressed as it comes back still plays and is recorded.
    pub(super) fn reset_sounding(&self, instrument: &mut dyn Instrument) {
        self.clear_live_offs();
        instrument.reset();
        self.forget_sent_controllers();
        for (note, cell) in self.active_notes.iter().enumerate() {
            if cell.load(Ordering::Relaxed) {
                instrument.note_off(note as u8);
            }
        }
        for cell in &self.active_notes {
            cell.store(false, Ordering::Relaxed);
        }
        for cell in &self.scheduled_off_sample {
            cell.store(i64::MAX, Ordering::Relaxed);
        }
        // What the MIDI stage still holds back of the song ends now; its note-ons never sound.
        self.midi_held.delays.release_into(Some(instrument));
        self.reset_midi_stage();
    }

    /// The MIDI effects stage's side of an instrument reset (Stop, a panic, back from a
    /// freeze), also for a track without an instrument: the keys its chain's output holds are
    /// ended at the next block that holds the instrument, and the chain's plugins are reset
    /// before they next process, since the written notes' offs never reach them.
    pub(super) fn reset_midi_stage(&self) {
        self.midi_held.instrument_reset();
        self.midi_effects.reset_before_next_process();
    }

    /// The MIDI effects stage does not run this block, the track muted or frozen with no
    /// listener: the keys its chain's output holds end, and the chain's plugins are reset
    /// before they next process, since the offs of the keys they were handed never reach
    /// them (an arpeggiator would step stale keys after the unmute).
    pub(super) fn midi_stage_skipped(&self) {
        self.midi_held.stage_stops();
        self.midi_effects.reset_before_next_process();
    }

    /// `apply_reset`, then CC 120 (All Sound Off) and CC 123 (All Notes
    /// Off) on all 16 channels, for a plugin that keeps a voice or a
    /// channel's notes the reset didn't reach: `AudioEngine::panic`. The
    /// caller holds `instrument`.
    pub(super) fn apply_panic(&self, instrument: &mut dyn Instrument) {
        self.apply_reset(instrument);
        for channel in 0..16 {
            instrument.control_change_at(ALL_SOUND_OFF, 0, channel, 0, false);
            instrument.control_change_at(ALL_NOTES_OFF, 0, channel, 0, false);
        }
    }

    /// `apply_reset` without the audio thread, for a track that didn't
    /// acknowledge a reset in time (see `AudioEngine::reset_all_and_wait`),
    /// or when there is no stream at all. On an audio-role helper thread
    /// (not the main thread, which is what CLAP's thread-check treats as
    /// the audio thread) it runs the reset plus one 64-frame render, so
    /// the note-offs reach the plugin now. A callback still mid-block gets
    /// a few milliseconds to finish; one that never lets go (a stalled
    /// stream) is left alone rather than hanging shutdown on it.
    pub fn reset_offline(&self, sample_rate: u32) {
        crate::audio_role::run_as_audio_role(|| {
            let mut slot = None;
            for _ in 0..20 {
                if let Ok(guard) = self.instrument.try_lock_audio() {
                    slot = Some(guard);
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            let Some(mut slot) = slot else {
                return;
            };
            let Some(instrument) = slot.as_mut() else {
                return;
            };
            let instrument: &mut dyn Instrument = instrument.as_mut();
            self.apply_reset(instrument);
            let mut scratch = [0.0f32; 64 * 2];
            let transport = crate::instrument::TransportInfo {
                tempo_bpm: 120.0,
                time_sig_num: 4,
                time_sig_den: 4,
                playing: false,
                song_pos_beats: 0.0,
                ..Default::default()
            };
            instrument.render(&mut scratch, 2, sample_rate, 0.0, 0.0, &transport);
        });
    }

    /// Empties the delay-compensation lines, so audio from before doesn't
    /// come out of them: before a render, while no stream runs (they are
    /// the audio thread's otherwise).
    pub(super) fn clear_compensation_delays(&self) {
        self.compensation.lock_ignore_poison().reset();
        self.sidechain_wait.lock_ignore_poison().reset();
        self.own_sound_wait.lock_ignore_poison().reset();
        self.received_wait.lock_ignore_poison().reset();
        self.effects.clear_latency_lines();
    }

    /// Loads `buffer` into the instrument via `clap.state` (the bundled
    /// Sampler), through its main-thread half; `false` if the plugin has no
    /// state extension.
    pub fn instrument_load_sample(&self, buffer: Arc<AudioBuffer>) -> bool {
        self.with_clap_main_thread(|main| main.load_sample(&buffer))
            .unwrap_or(false)
    }

    /// The bundled Sampler's slice table settings, through its main-thread half; `None` for
    /// another instrument.
    pub fn sampler_slice_table(&self) -> Option<sample_asset::SliceTable> {
        self.with_clap_main_thread(|main| main.sampler_slice_table())
            .flatten()
    }

    /// Sets the bundled Sampler's slice table settings (no undo step: the app's
    /// `edit_slice_table` makes one); whether it took.
    pub fn set_sampler_slice_table(&self, table: &sample_asset::SliceTable) -> bool {
        self.with_clap_main_thread(|main| main.set_sampler_slice_table(table))
            .unwrap_or(false)
    }

    /// The bundled Sampler's resolved slices; `None` for another instrument.
    pub fn sampler_slices(&self) -> Option<crate::clap_host::SamplerSlices> {
        self.with_clap_main_thread(|main| main.sampler_slices())
            .flatten()
    }

    /// The bundled Sampler's ranked onsets; `None` for another instrument and while they are
    /// being found (asking starts that).
    pub fn sampler_onsets(&self) -> Option<Vec<sample_asset::OnsetPoint>> {
        self.with_clap_main_thread(|main| main.sampler_onsets())
            .flatten()
    }

    /// The instrument's whole saved state for a project save or an undo
    /// step: `effects::EffectSlot::save_state` for a track's instrument.
    pub fn save_instrument_state(
        &self,
        heartbeat: Option<&AtomicU64>,
    ) -> Option<crate::plugin_source::SavedPluginState> {
        self.host
            .save_state(&self.instrument, heartbeat, |instrument| {
                if let Some(instrument) = instrument {
                    instrument.flush_params_offline();
                }
            })
    }

    /// Loads `state` into the live instrument (an undo step that changed its state but kept
    /// the instance); whether it took.
    pub fn load_instrument_state(&self, state: &crate::plugin_source::SavedPluginState) -> bool {
        self.with_native_gui_mut(|gui| gui.load_state(state))
            .unwrap_or(false)
    }

    /// Runs `f` on the CLAP instrument's main-thread half, if there is one.
    /// Never touches `instrument`.
    pub fn with_clap_main_thread<R>(
        &self,
        f: impl FnOnce(&mut crate::clap_host::ClapMainThread) -> R,
    ) -> Option<R> {
        self.host.with_clap_main_thread(f)
    }

    /// Tests only: the instrument's lock, for holding it the way a busy
    /// audio thread would.
    #[cfg(test)]
    pub fn instrument_mutex_for_test(&self) -> &AudioMutex<Option<Box<dyn Instrument>>> {
        &self.instrument
    }

    /// Tests only: runs `f` on the CLAP instrument, holding its lock.
    #[cfg(test)]
    pub fn with_clap_instrument_mut<R>(
        &self,
        f: impl FnOnce(&mut crate::clap_host::ClapInstrument) -> R,
    ) -> Option<R> {
        let mut guard = self.instrument.lock_for_test();
        let instrument = guard.as_mut()?;
        let clap_instrument = instrument
            .as_any_mut()
            .downcast_mut::<crate::clap_host::ClapInstrument>()?;
        Some(f(clap_instrument))
    }

    /// The current instrument's state-dirty epoch (`PluginReadouts::
    /// state_dirty_epoch`), without cloning the handle.
    pub fn instrument_state_dirty_epoch(&self) -> u64 {
        self.readouts.lock_ignore_poison().state_dirty_epoch()
    }

    /// The current instrument's readouts handle (see `plugin_readouts`).
    pub fn instrument_readouts(&self) -> Arc<crate::plugin_readouts::PluginReadouts> {
        self.readouts.lock_ignore_poison().clone()
    }

    /// Runs `f` on the instrument's native-GUI state — a separate lock
    /// the audio thread never takes, so per-frame GUI upkeep never
    /// contends with `process()`.
    pub fn with_native_gui_mut<R>(
        &self,
        f: impl FnOnce(&mut dyn crate::plugin_gui::NativeGui) -> R,
    ) -> Option<R> {
        self.host.with_native_gui_mut(f)
    }

    /// See `gui_supported_cache`'s own field doc comment.
    pub fn gui_supported_cache(&self) -> &crate::plugin_gui::GuiSupportedCache {
        &self.host.gui_supported_cache
    }

    /// Test-only: renders the instrument directly, without the callback.
    #[cfg(test)]
    pub fn render_for_test(
        &self,
        output: &mut [f32],
        out_channels: usize,
        sample_rate: u32,
        gain_l: f32,
        gain_r: f32,
    ) {
        if let Some(instrument) = self.instrument.lock_for_test().as_mut() {
            self.drain_live_events(
                instrument.as_mut(),
                &crate::live_events::LiveTiming::IMMEDIATE,
                &crate::live_events::BlockCapture::NONE,
                &DropoutCounters::default(),
            );
            let transport = crate::instrument::TransportInfo {
                tempo_bpm: 120.0,
                time_sig_num: 4,
                time_sig_den: 4,
                playing: false,
                song_pos_beats: 0.0,
                ..Default::default()
            };
            instrument.render(
                output,
                out_channels,
                sample_rate,
                gain_l,
                gain_r,
                &transport,
            );
        }
    }
}
