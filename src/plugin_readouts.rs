//! Lock-free "readouts" a hosted plugin publishes for the GUI.
//!
//! The Sampler's playhead, the dynamics plugins' gain-reduction meter and
//! the Luthier's budget are Slimphonic's own CLAP extensions, and their
//! panels used to query them every frame through the instrument/effect
//! mutex — the same mutex the audio callback `try_lock`s to render, so a
//! GUI read landing at the wrong instant dropped that track's block. The
//! host now polls the extension itself right after `process()`, on the
//! audio thread, and stores the values here; the GUI reads plain atomics.
//!
//! One `Arc<PluginReadouts>` is created per hosted CLAP or VST3 instance and
//! shared with the `EffectSlot`/`TrackHandle` that owns it.

use crate::atomic_value::AtomicF32;
use std::sync::atomic::{fence, AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};

/// `PluginReadouts::envelope_phase`: where the envelope was at the end of
/// a block, and that block's stamp in the spectrum tap's frame count.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EnvelopeReading {
    pub phase: f32,
    pub cycle_samples: f32,
    pub frames: u64,
}

/// Which host callbacks a plugin calls, counted by `HostCalls`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostCall {
    Flush,
    Callback,
    Rescan,
    Restart,
    Process,
}

const HOST_CALL_KINDS: usize = 5;

/// Counts of the plugin's host callbacks, for the wrapper's facts line: a plugin
/// that calls `request_flush` or `request_callback` every block costs more than it
/// seems. The callbacks (any thread, `process()` included) only `fetch_add`; the GUI
/// turns the counts into per-second rates, once a second.
#[derive(Default)]
pub struct HostCalls {
    counts: [AtomicU64; HOST_CALL_KINDS],
    /// GUI thread only: when and at what counts the rates were last taken, and the rates.
    watch: std::sync::Mutex<Option<HostCallWatch>>,
}

struct HostCallWatch {
    at: std::time::Instant,
    counts: [u64; HOST_CALL_KINDS],
    rates: [u32; HOST_CALL_KINDS],
}

impl HostCalls {
    /// Audio or any thread: one call of `kind` arrived.
    pub fn note(&self, kind: HostCall) {
        self.counts[kind as usize].fetch_add(1, Ordering::Relaxed);
    }

    #[cfg(test)]
    pub fn count(&self, kind: HostCall) -> u64 {
        self.counts[kind as usize].load(Ordering::Relaxed)
    }

    /// GUI thread: the calls per second as of the last full second, in the order
    /// flush, callback, rescan, restart, process; `None` while all are zero.
    pub fn rates(&self) -> Option<[u32; HOST_CALL_KINDS]> {
        self.rates_at(std::time::Instant::now())
    }

    fn rates_at(&self, now: std::time::Instant) -> Option<[u32; HOST_CALL_KINDS]> {
        let counts: [u64; HOST_CALL_KINDS] =
            std::array::from_fn(|i| self.counts[i].load(Ordering::Relaxed));
        let mut watch = self.watch.lock().unwrap_or_else(|e| e.into_inner());
        let w = watch.get_or_insert(HostCallWatch {
            at: now,
            counts,
            rates: [0; HOST_CALL_KINDS],
        });
        let elapsed = now.saturating_duration_since(w.at).as_secs_f64();
        if elapsed >= 1.0 {
            w.rates = std::array::from_fn(|i| {
                (counts[i].saturating_sub(w.counts[i]) as f64 / elapsed).round() as u32
            });
            w.at = now;
            w.counts = counts;
        }
        w.rates.iter().any(|&r| r > 0).then_some(w.rates)
    }
}

/// The largest magnitude the host accepts from a plugin (and from a decoded file): +120 dBFS.
/// A finite 1e38 overflows in the host's own sums, so it is as bad as a NaN.
pub const MAX_SANE_SAMPLE: f32 = audio_decode::MAX_SAMPLE_MAGNITUDE;

/// How many frames of clean blocks end an episode: half a second at 48 kHz. Counted in
/// frames, so the block size does not matter.
pub const CLEAN_RUN_FRAMES: u32 = 24_000;

/// The host's check on what a plugin wrote: a NaN, an infinity or an absurd magnitude must
/// not travel on (into the next effect's feedback tank, a bus, the meters, a file). One per
/// hosted instrument (`TrackHandle`) and per effect slot (`EffectSlot`), which is where every
/// plugin's output, of every format and sandboxed or not, passes exactly once.
///
/// A bad block starts an episode. The plugin is reset once, on that first block, and every
/// block of it is silent for as long as the episode lasts, whatever the plugin returns (a
/// sandboxed effect's reset voids its frames in flight, and a void frame plays the input: the
/// guard's silence holds over that). The episode ends when the plugin has written
/// `CLEAN_RUN_FRAMES` of clean blocks since its last bad one; the next block returns with a
/// linear fade-in.
#[derive(Default)]
pub struct AudioGuard {
    /// A bad block was seen and no long enough clean run has followed.
    in_episode: AtomicBool,
    /// Frames of clean blocks since the episode's last bad block.
    clean_frames: AtomicU32,
    /// An episode began and the GUI has not reported it yet.
    unreported: AtomicBool,
}

impl AudioGuard {
    /// Audio thread, after the plugin wrote `block`: whether every sample is finite and at
    /// most `MAX_SANE_SAMPLE`. One pass the compiler vectorises: `x * 0.0` is 0 for a finite
    /// `x` and NaN otherwise, and a NaN stays in the lane's sum; the lanes' running maximum
    /// of `|x|` catches a finite value that is too large (an infinity is caught by both).
    pub fn is_sane(block: &[f32]) -> bool {
        let mut sums = [0.0f32; 8];
        let mut peaks = [0.0f32; 8];
        let (chunks, rest) = block.as_chunks::<8>();
        for chunk in chunks {
            for ((sum, peak), x) in sums.iter_mut().zip(&mut peaks).zip(chunk) {
                *sum += x * 0.0;
                let magnitude = x.abs();
                *peak = if magnitude > *peak { magnitude } else { *peak };
            }
        }
        let mut tail_sum = 0.0f32;
        let mut tail_peak = 0.0f32;
        for x in rest {
            tail_sum += x * 0.0;
            tail_peak = tail_peak.max(x.abs());
        }
        let peak = peaks.iter().fold(tail_peak, |m, p| m.max(*p));
        sums.iter().sum::<f32>() + tail_sum == 0.0 && peak <= MAX_SANE_SAMPLE
    }

    /// Audio thread, after the plugin wrote `block` of `channels` interleaved channels: a bad
    /// block, and every block while the episode lasts, becomes silence (not the dry input: a
    /// broken effect that passed dry would hide the fault and jump the level). Returns `true`
    /// on the first bad block of an episode only, for the caller to reset the plugin (its
    /// state, a delay's tank, may hold the NaN). Counts every bad block in `bad_blocks`; an
    /// episode also owes the user one message (`take_report`). Allocates nothing, takes no
    /// lock.
    pub fn screen(&self, block: &mut [f32], channels: usize, bad_blocks: &AtomicU64) -> bool {
        let sane = Self::is_sane(block);
        if !self.in_episode.load(Ordering::Relaxed) {
            if sane {
                return false;
            }
            block.fill(0.0);
            bad_blocks.fetch_add(1, Ordering::Relaxed);
            self.clean_frames.store(0, Ordering::Relaxed);
            self.in_episode.store(true, Ordering::Relaxed);
            self.unreported.store(true, Ordering::Release);
            crate::gui_wake::wake();
            return true;
        }
        let frames = (block.len() / channels.max(1)) as u32;
        let clean_before = self.clean_frames.load(Ordering::Relaxed);
        if !sane {
            bad_blocks.fetch_add(1, Ordering::Relaxed);
            self.clean_frames.store(0, Ordering::Relaxed);
        } else if clean_before >= CLEAN_RUN_FRAMES {
            self.in_episode.store(false, Ordering::Relaxed);
            fade_in(block, channels);
            return false;
        } else {
            self.clean_frames
                .store(clean_before.saturating_add(frames), Ordering::Relaxed);
        }
        block.fill(0.0);
        false
    }

    /// GUI thread: whether an episode began since the last call; reads and clears.
    pub fn take_report(&self) -> bool {
        self.unreported.swap(false, Ordering::AcqRel)
    }
}

/// A linear ramp from silence to the block's own level over the block, so a plugin's return
/// from an episode does not click.
fn fade_in(block: &mut [f32], channels: usize) {
    let channels = channels.max(1);
    let frames = (block.len() / channels).max(1) as f32;
    for (n, frame) in block.chunks_mut(channels).enumerate() {
        let gain = (n + 1) as f32 / frames;
        for x in frame {
            *x *= gain;
        }
    }
}

#[derive(Default)]
pub struct PluginReadouts {
    /// The plugin's host callbacks so far (`HostCalls`).
    pub host_calls: HostCalls,
    /// `None` until a voice is active (stored as NaN).
    sampler_playhead: AtomicF32Opt,
    /// `None` when the plugin has no meter extension (stored as NaN).
    gain_reduction_db: AtomicF32Opt,
    /// The detector's level (dB) and the automatic makeup (dB) from the
    /// same meter; `None` when the plugin doesn't report them (a meter
    /// built before they existed leaves them at the struct's defaults).
    input_level_db: AtomicF32Opt,
    makeup_db: AtomicF32Opt,
    /// The swept value a modulation effect reports after each block, in the plugin's own unit
    /// (the Flanger: delay in ms; the Phaser: frequency in Hz); `None` without the sweep extension.
    sweep: AtomicF32Opt,
    /// A cyclic envelope's phase and cycle length in samples, as the
    /// plugin last reported them; `None` without the envelope-phase
    /// extension (stored as NaN). Audio thread only: the GUI reads the
    /// published copy below, which adds the tap's frame stamp.
    envelope_phase: AtomicF32Opt,
    envelope_cycle_samples: AtomicF32Opt,
    /// The published triple, behind a seqlock (`envelope_seq`: odd while
    /// the audio thread writes) so the GUI never pairs one block's phase
    /// with another's stamp.
    envelope_seq: AtomicU32,
    envelope_published_present: AtomicBool,
    envelope_published_phase: AtomicF32,
    envelope_published_cycle_samples: AtomicF32,
    envelope_published_frames: AtomicU64,
    luthier_present: AtomicBool,
    luthier_budget_used_ns: AtomicF32,
    luthier_budget_ns: AtomicF32,
    luthier_impacts_per_s: AtomicF32,
    /// `LuthierReadout`'s counts, in `LuthierReadout::counts` order.
    luthier_counts: [AtomicU32; LUTHIER_COUNTS],
    luthier_key_vel_share: [AtomicF32; LUTHIER_KEY_VEL_SLIDERS],
    /// Zuiver's pitch readout (`ZuiverReadout`), field by field: a panel reads a display value
    /// that may pair one block's pitch with the next block's sets, which nobody can see.
    zuiver_present: AtomicBool,
    zuiver_voiced: AtomicBool,
    zuiver_heard_hz: AtomicF32,
    zuiver_output_hz: AtomicF32,
    zuiver_held: AtomicU32,
    zuiver_latched: AtomicU32,
    zuiver_lingering: [AtomicU8; 12],
    /// Set when every parameter should be read back (more of the plugin's
    /// own parameter events than `changed_params` holds); the GUI's
    /// parameter poll (`SlimphonicApp::poll_plugin_params`) then reads
    /// this instance in a full pass ahead of its round-robin turn.
    params_dirty: AtomicBool,
    /// The params the plugin's own parameter events named (a knob dragged
    /// in its native GUI), read back one by one ahead of anything else.
    changed_params: ChangedParams,
    /// Each value event the plugin sent, with the value and whether its GUI gesture for that
    /// param was open: what tells a user's edit from a late echo while an automation
    /// adjusts the param (`param_mirror`).
    param_edits: ParamEdits,
    /// What the plugin wants from the main thread, as `ATTENTION_*` bits:
    /// set from any thread (a host callback inside `process()`, the fd
    /// waker), taken in one swap by the GUI's per-frame pass
    /// (`SlimphonicApp::service_plugin_callbacks`), which acts on each bit.
    attention: AtomicU32,
    /// Bumped each time the plugin reports a state change its params don't
    /// show (CLAP `clap_host_state.mark_dirty`, VST3 `IComponentHandler2::
    /// setDirty`) or the host itself changes that state for the user (a
    /// preset, a Drum Kit pad); part of the unsaved-changes plugin hash
    /// (`SlimphonicApp::plugin_hash`), so a save "sees" it.
    state_dirty_epoch: AtomicU64,
    /// Set while the host itself loads the plugin's state
    /// (`while_host_loads_state`): a "state changed" signal the plugin
    /// raises then is the host's own doing (`mark_state_dirty_from_plugin`
    /// ignores it). Main thread only; atomic for `Sync`.
    host_loading_state: AtomicBool,
    /// The plugin refused the saved state the host loaded it with (a
    /// project open, an undo), so it runs with its defaults; the loader
    /// takes it to report (`take_saved_state_refused`).
    saved_state_refused: AtomicBool,
    /// `clap_host_params.rescan` flags (and `RESCAN_CLEAR_PENDING` after a
    /// `clear`) since the poll last looked; see `request_param_rescan`.
    rescan_flags: AtomicU32,
    /// The plugin's last `process` returned `CLAP_PROCESS_ERROR` (a
    /// bundled plugin does so for good once it panicked), for the panel's
    /// "plugin error" line.
    process_failed: AtomicBool,
    /// The audio half let the plugin sleep (`plugin_sleep.rs`): it is not
    /// processed until something wakes it. For the CPU popup.
    asleep: AtomicBool,
    /// The user turned "May be put to sleep when silent" off for this plugin: the audio
    /// half never lets it sleep and wakes it if it does. Inverted so the default is a
    /// plugin that may sleep.
    keep_awake: AtomicBool,
    /// The keys the instrument holds (bit `k` for key `k`, every channel folded) as the low and
    /// high 64 keys: what a panel's key strip lights.
    held_keys: [AtomicU64; 2],
    /// The last blocks' applied gain, for a panel's scrolling scope.
    gain_ring: GainRing,
    /// Where the note and MIDI events the plugin sends go (`note_out`). Unset in the app's
    /// process, where a CLAP effect with a note output collects them in its own list
    /// (`Effect::take_notes`) instead. A sandbox child sets it to the ring that carries them
    /// back to the app.
    note_out: std::sync::OnceLock<NoteOutSink>,
}

/// `PluginReadouts::set_note_out`: called on the audio thread inside `process`, with the
/// event's frame in that call as its offset; must neither allocate nor block.
pub type NoteOutSink = Box<dyn Fn(&crate::note_log::TapEvent) + Send + Sync>;

/// `PluginReadouts::attention`: the plugin asked for `on_main_thread`
/// (`request_callback`).
pub const ATTENTION_CALLBACK: u32 = 1 << 0;
/// `PluginReadouts::attention`: one of the plugin's run-loop fds (CLAP
/// `posix-fd-support`, a VST3 `IRunLoop` handler) is ready; the fd waker
/// (`fd_waker.rs`) sets it.
pub const ATTENTION_FD: u32 = 1 << 1;
/// `PluginReadouts::attention`: the plugin's static mini curve changed
/// (`clap.mini-curve-display`'s `changed`); it is rendered again the next
/// time its effect slot draws it.
pub const ATTENTION_CURVE: u32 = 1 << 2;
/// `PluginReadouts::attention`: the plugin wants a deactivate/activate
/// cycle (CLAP `request_restart`, or a port rescan that needs one); the
/// per-frame pass runs it (`clap_host::restart`).
pub const ATTENTION_RESTART: u32 = 1 << 3;
/// `PluginReadouts::attention`: the plugin said its latency changed (CLAP
/// `latency_changed`, or `request_restart`, so a declined restart still
/// picks a new latency up). Unlike the others it is not taken by
/// `take_attention` but by the latency refresh (`NativeGui::latency_if_due`,
/// through `take_attention_bit`), which runs on its own schedule.
pub const ATTENTION_LATENCY: u32 = 1 << 4;
/// `PluginReadouts::attention`: a VST3 plugin reported a parameter edit
/// (`IComponentHandler::performEdit` and friends) or a restart that the
/// GUI thread has yet to apply.
pub const ATTENTION_PARAM_EDIT: u32 = 1 << 5;

/// Set in `PluginReadouts::rescan_flags` beside the spec's own bits when the
/// plugin called `clap_host_params.clear` (the ids wait in the main-thread
/// host state); the spec's flags use bits 0-3.
pub const RESCAN_CLEAR_PENDING: u32 = 1 << 31;

/// Room for this many parameter ids between two GUI frames; a plugin
/// moving more at once gets a full pass instead.
const CHANGED_PARAMS_CAPACITY: u32 = 64;

/// A wait-free single-producer, single-consumer ring of param ids (CLAP
/// ids, VST3 `ParamID`s): the producer is whoever calls the plugin's
/// `process` or `flush` (never two at once), the consumer the GUI's
/// parameter poll.
struct ChangedParams {
    ids: [AtomicU32; CHANGED_PARAMS_CAPACITY as usize],
    /// Ids pushed so far (wrapping); written by the producer only.
    head: AtomicU32,
    /// Ids popped so far (wrapping); written by the consumer only.
    tail: AtomicU32,
}

impl Default for ChangedParams {
    fn default() -> Self {
        Self {
            ids: std::array::from_fn(|_| AtomicU32::new(0)),
            head: AtomicU32::new(0),
            tail: AtomicU32::new(0),
        }
    }
}

impl ChangedParams {
    /// Queues `id`; `false` if the ring is full. An id equal to the last
    /// one still queued isn't queued again (a drag reports every block),
    /// since the poll reads the value current when it gets there.
    fn push(&self, id: u32) -> bool {
        let head = self.head.load(Ordering::Relaxed);
        let tail = self.tail.load(Ordering::Acquire);
        let queued = head.wrapping_sub(tail);
        if queued > 0
            && self.ids[(head.wrapping_sub(1) % CHANGED_PARAMS_CAPACITY) as usize]
                .load(Ordering::Relaxed)
                == id
        {
            return true;
        }
        if queued >= CHANGED_PARAMS_CAPACITY {
            return false;
        }
        self.ids[(head % CHANGED_PARAMS_CAPACITY) as usize].store(id, Ordering::Relaxed);
        self.head.store(head.wrapping_add(1), Ordering::Release);
        true
    }

    fn pop(&self) -> Option<u32> {
        let tail = self.tail.load(Ordering::Relaxed);
        let head = self.head.load(Ordering::Acquire);
        if tail == head {
            return None;
        }
        let id = self.ids[(tail % CHANGED_PARAMS_CAPACITY) as usize].load(Ordering::Relaxed);
        self.tail.store(tail.wrapping_add(1), Ordering::Release);
        Some(id)
    }
}

/// Room for this many value events between two GUI frames; the rest are dropped (the
/// poll still sees the param through `ChangedParams`).
const PARAM_EDITS_CAPACITY: u32 = 64;
/// How many params a plugin may hold a gesture open on at once.
const OPEN_GESTURES: usize = 16;

/// One value event a plugin sent from its side.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParamEdit {
    pub id: u32,
    pub value: f32,
    /// Its param's `PARAM_GESTURE_BEGIN` had come and the `_END` had not.
    pub gestured: bool,
}

/// A wait-free single-producer, single-consumer ring of `ParamEdit`s, plus the set of
/// params whose gesture is open (written by the producer only). Same producer and
/// consumer as `ChangedParams`.
struct ParamEdits {
    /// Param id in the high 32 bits, the value's f32 bits in the low.
    slots: [AtomicU64; PARAM_EDITS_CAPACITY as usize],
    gestured: [AtomicBool; PARAM_EDITS_CAPACITY as usize],
    head: AtomicU32,
    tail: AtomicU32,
    /// `id | OPEN` per open gesture, 0 for a free entry.
    open: [AtomicU64; OPEN_GESTURES],
}

/// Marks an `open` entry as taken (ids use 32 bits, so id 0 stays distinct from "free").
const OPEN: u64 = 1 << 32;

impl Default for ParamEdits {
    fn default() -> Self {
        Self {
            slots: std::array::from_fn(|_| AtomicU64::new(0)),
            gestured: std::array::from_fn(|_| AtomicBool::new(false)),
            head: AtomicU32::new(0),
            tail: AtomicU32::new(0),
            open: std::array::from_fn(|_| AtomicU64::new(0)),
        }
    }
}

impl ParamEdits {
    fn gesture(&self, id: u32, begin: bool) {
        let tag = OPEN | u64::from(id);
        let already = self.open.iter().find(|e| e.load(Ordering::Relaxed) == tag);
        match (begin, already) {
            (true, None) => {
                if let Some(free) = self.open.iter().find(|e| e.load(Ordering::Relaxed) == 0) {
                    free.store(tag, Ordering::Relaxed);
                }
            }
            (false, Some(entry)) => entry.store(0, Ordering::Relaxed),
            _ => {}
        }
    }

    fn is_open(&self, id: u32) -> bool {
        let tag = OPEN | u64::from(id);
        self.open.iter().any(|e| e.load(Ordering::Relaxed) == tag)
    }

    fn push(&self, id: u32, value: f32) {
        let head = self.head.load(Ordering::Relaxed);
        let tail = self.tail.load(Ordering::Acquire);
        if head.wrapping_sub(tail) >= PARAM_EDITS_CAPACITY {
            return;
        }
        let slot = (head % PARAM_EDITS_CAPACITY) as usize;
        self.slots[slot].store(
            (u64::from(id) << 32) | u64::from(value.to_bits()),
            Ordering::Relaxed,
        );
        self.gestured[slot].store(self.is_open(id), Ordering::Relaxed);
        self.head.store(head.wrapping_add(1), Ordering::Release);
    }

    fn pop(&self) -> Option<ParamEdit> {
        let tail = self.tail.load(Ordering::Relaxed);
        if tail == self.head.load(Ordering::Acquire) {
            return None;
        }
        let slot = (tail % PARAM_EDITS_CAPACITY) as usize;
        let packed = self.slots[slot].load(Ordering::Relaxed);
        let edit = ParamEdit {
            id: (packed >> 32) as u32,
            value: f32::from_bits(packed as u32),
            gestured: self.gestured[slot].load(Ordering::Relaxed),
        };
        self.tail.store(tail.wrapping_add(1), Ordering::Release);
        Some(edit)
    }
}

/// How many blocks of applied gain `PluginReadouts` keeps: the scrolling
/// scope's 2.05 s window at 64-frame blocks and 96 kHz is 3072 blocks.
pub const GAIN_TRACE_BLOCKS: usize = 4096;
const GAIN_FRAMES_BITS: u32 = 48;
const GAIN_FRAMES_MASK: u64 = (1 << GAIN_FRAMES_BITS) - 1;
/// Gain is stored in hundredths of a dB, a signed 16-bit number.
const GAIN_UNITS_PER_DB: f32 = 100.0;

/// A fixed ring of `(frames stamp, gain dB)` per block. Each entry is one
/// `AtomicU64` (48 bits of stamp, 16 of gain), so a reader can never see
/// a stamp from one write beside a gain from another; the audio thread is
/// the only writer and never waits on the reader.
struct GainRing {
    slots: [AtomicU64; GAIN_TRACE_BLOCKS],
    /// Entries written so far; entry `i` lives in slot `i % GAIN_TRACE_BLOCKS`.
    head: AtomicU64,
}

impl Default for GainRing {
    fn default() -> Self {
        Self {
            slots: std::array::from_fn(|_| AtomicU64::new(0)),
            head: AtomicU64::new(0),
        }
    }
}

/// A copy of the gain ring, oldest first: `(frames, gain_db)` where
/// `frames` is the spectrum tap's `frames_pushed` at the end of the block
/// the gain was applied in, so it lines up with the tap's audio.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GainTrace {
    pub entries: Vec<(u64, f32)>,
}

impl GainTrace {
    /// The newest block's stamp.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn newest_frames(&self) -> Option<u64> {
        self.entries.last().map(|&(frames, _)| frames)
    }
}

/// A gain in dB as a `GainRing` slot's low 16 bits.
fn pack_gain(frames: u64, gain_db: f32) -> u64 {
    let units = (gain_db * GAIN_UNITS_PER_DB)
        .round()
        .clamp(i16::MIN as f32, i16::MAX as f32) as i16;
    ((frames & GAIN_FRAMES_MASK) << 16) | units as u16 as u64
}

fn unpack_gain(slot: u64) -> (u64, f32) {
    let units = (slot & 0xffff) as u16 as i16;
    (slot >> 16, units as f32 / GAIN_UNITS_PER_DB)
}

/// An `AtomicF32` whose NaN means "no value".
struct AtomicF32Opt(AtomicF32);

impl Default for AtomicF32Opt {
    fn default() -> Self {
        Self(AtomicF32::new(f32::NAN))
    }
}

impl AtomicF32Opt {
    fn get(&self) -> Option<f32> {
        let v = self.0.get();
        (!v.is_nan()).then_some(v)
    }
    fn set(&self, v: Option<f32>) {
        self.0.set(v.unwrap_or(f32::NAN));
    }
}

/// Slim Luthier's engine readouts as its panel shows them — mirrors
/// `clap_abi::ClapLuthierReadouts`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LuthierReadout {
    pub voices: u32,
    /// How many voices of the current patch the CPU budget holds.
    pub voice_cap: u32,
    pub budget_used_ns: f32,
    pub budget_ns: f32,
    pub events_dropped: u32,
    /// Voices the energy guard faded out.
    pub runaway_voices: u32,
    /// Whole-network resets (a non-finite value reached the bridge).
    pub network_resets: u32,
    /// Notes the FDTD grid couldn't resolve, played on the waveguide.
    pub fdtd_fallbacks: u32,
    /// Stolen voices cut short instead of faded.
    pub hard_cuts: u32,
    /// Key/Vel sliders detached from their macro, bit `k` for the `k`th.
    pub key_vel_detached: u32,
    /// Each Key/Vel slider's macro share (what it reads while attached;
    /// setting it reattaches it).
    pub key_vel_share: [f32; LUTHIER_KEY_VEL_SLIDERS],
    /// Held voices the governor faded under a sustained overload.
    pub overload_steals: u32,
    /// Sympathetic strings re-placed at a new pitch.
    pub sym_replacements: u32,
    /// Rattle strikes per second.
    pub rattle_impacts_per_s: f32,
}

pub const LUTHIER_KEY_VEL_SLIDERS: usize = clap_abi::CLAP_LUTHIER_KEY_VEL_SLIDERS;
const LUTHIER_COUNTS: usize = 10;

impl LuthierReadout {
    fn counts(&self) -> [u32; LUTHIER_COUNTS] {
        [
            self.voices,
            self.voice_cap,
            self.events_dropped,
            self.runaway_voices,
            self.network_resets,
            self.fdtd_fallbacks,
            self.hard_cuts,
            self.key_vel_detached,
            self.overload_steals,
            self.sym_replacements,
        ]
    }
}

/// What Zuiver's panel draws, mirroring `clap_abi::ClapZuiverReadouts`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ZuiverReadout {
    /// The detector hears a voice.
    pub voiced: bool,
    /// The pitch heard and the one it is moved to (heard x the ratio applied), in Hz, for the
    /// audio heard now; 0 while unvoiced, and the second 0 too while there is no note.
    pub heard_hz: f32,
    pub output_hz: f32,
    /// Pitch classes held on the MIDI input and latched as the target set, bit 0 = C.
    pub held: u32,
    pub latched: u32,
    /// How much of each pitch class's linger time is left, 0..=255, indexed by pitch class.
    pub lingering: [u8; 12],
}

impl PluginReadouts {
    pub fn mark_params_dirty(&self) {
        self.params_dirty.store(true, Ordering::Release);
    }

    /// The plugin reported a new value for param `id` itself (audio
    /// thread, from its output events or output parameter changes): the
    /// poll reads that one param. Wait-free; a full ring marks every param
    /// dirty instead.
    pub fn param_changed(&self, id: u32) {
        if !self.changed_params.push(id) {
            self.mark_params_dirty();
        }
        crate::gui_wake::wake();
    }

    /// Main thread, once: sends the plugin's note output to `sink` from now on. `false` when
    /// one was set already.
    pub fn set_note_out(&self, sink: NoteOutSink) -> bool {
        self.note_out.set(sink).is_ok()
    }

    /// Audio thread, inside `process`: a note or MIDI event the plugin sent, `offset_frames`
    /// into the call.
    pub fn note_out(&self, event: &crate::note_log::TapEvent) {
        if let Some(sink) = self.note_out.get() {
            sink(event);
        }
    }

    /// The plugin sent a value event for param `id` (audio thread, wait-free): kept with
    /// whether its gesture was open, for the edit rule while an automation adjusts it.
    pub fn param_value_event(&self, id: u32, value: f64) {
        self.param_edits.push(id, value as f32);
    }

    /// The plugin opened (`begin`) or closed its gesture on param `id` (audio thread).
    pub fn param_gesture_event(&self, id: u32, begin: bool) {
        self.param_edits.gesture(id, begin);
    }

    /// The next value event `param_value_event` kept, oldest first.
    pub fn take_param_edit(&self) -> Option<ParamEdit> {
        self.param_edits.pop()
    }

    /// The next param id `param_changed` queued, oldest first.
    pub fn take_changed_param(&self) -> Option<u32> {
        self.changed_params.pop()
    }

    /// `clap_host_params.rescan` / `clear` (main thread): ORs `flags` in
    /// for the next frame's poll (`SlimphonicApp::poll_plugin_params`).
    pub fn request_param_rescan(&self, flags: u32) {
        self.rescan_flags.fetch_or(flags, Ordering::AcqRel);
        crate::gui_wake::wake();
    }

    /// Whether a rescan is owed, without clearing it.
    pub fn param_rescan_pending(&self) -> bool {
        self.rescan_flags.load(Ordering::Acquire) != 0
    }

    /// Reads and clears the accumulated rescan flags.
    pub fn take_param_rescan(&self) -> u32 {
        self.rescan_flags.swap(0, Ordering::AcqRel)
    }

    /// ORs `bits` (`ATTENTION_*`) in for the next frame's pass and wakes the GUI for it.
    /// Wait-free; safe on the audio thread.
    pub fn request_attention(&self, bits: u32) {
        self.attention.fetch_or(bits, Ordering::AcqRel);
        crate::gui_wake::wake();
    }

    /// The `ATTENTION_*` bits owed, without clearing them.
    pub fn attention_pending(&self) -> u32 {
        self.attention.load(Ordering::Acquire)
    }

    /// Reads and clears every owed bit but `ATTENTION_LATENCY` (left for
    /// the latency refresh); the caller acts on each.
    pub fn take_attention(&self) -> u32 {
        self.attention
            .fetch_and(ATTENTION_LATENCY, Ordering::AcqRel)
            & !ATTENTION_LATENCY
    }

    /// Reads and clears just `bit`.
    pub fn take_attention_bit(&self, bit: u32) -> bool {
        self.attention.fetch_and(!bit, Ordering::AcqRel) & bit != 0
    }

    /// One more unsaved state change (see `state_dirty_epoch`). Wait-free.
    pub fn mark_state_dirty(&self) {
        self.state_dirty_epoch.fetch_add(1, Ordering::Relaxed);
    }

    /// The plugin's own "my state changed" signal (CLAP `mark_dirty`, VST3
    /// `setDirty`): counted like `mark_state_dirty`, except while the host
    /// loads the plugin's state, when it is ignored so an opened or undone
    /// project does not read as unsaved.
    pub fn mark_state_dirty_from_plugin(&self) {
        if !self.host_loading_state.load(Ordering::Relaxed) {
            self.mark_state_dirty();
        }
    }

    /// Runs `load` (a host-initiated state load) with
    /// `mark_state_dirty_from_plugin` ignored. Nests. Main thread only.
    pub fn while_host_loads_state<R>(&self, load: impl FnOnce() -> R) -> R {
        let outer = self.host_loading_state.swap(true, Ordering::Relaxed);
        let result = load();
        self.host_loading_state.store(outer, Ordering::Relaxed);
        result
    }

    /// Records that the plugin refused its saved state (see
    /// `saved_state_refused`). Main thread.
    pub fn note_saved_state_refused(&self) {
        self.saved_state_refused.store(true, Ordering::Relaxed);
    }

    /// Whether the plugin refused its saved state since the last call.
    pub fn take_saved_state_refused(&self) -> bool {
        self.saved_state_refused.swap(false, Ordering::Relaxed)
    }

    /// Whether the host is inside `while_host_loads_state`. Any thread.
    pub fn host_is_loading_state(&self) -> bool {
        self.host_loading_state.load(Ordering::Relaxed)
    }

    /// How many state changes `mark_state_dirty` has counted.
    pub fn state_dirty_epoch(&self) -> u64 {
        self.state_dirty_epoch.load(Ordering::Relaxed)
    }

    /// Audio thread, after each `process`.
    pub fn set_process_failed(&self, failed: bool) {
        self.process_failed.store(failed, Ordering::Relaxed);
    }

    /// Whether the plugin's last `process` reported an error.
    pub fn process_failed(&self) -> bool {
        self.process_failed.load(Ordering::Relaxed)
    }

    /// Audio thread, when the audio half lets the plugin sleep or wakes it.
    pub fn set_asleep(&self, asleep: bool) {
        self.asleep.store(asleep, Ordering::Relaxed);
    }

    /// GUI thread: the per-plugin "May be put to sleep when silent" setting.
    pub fn set_may_sleep(&self, may_sleep: bool) {
        self.keep_awake.store(!may_sleep, Ordering::Relaxed);
    }

    /// Audio thread, once per block (single writer): the keys the instrument holds. Stores
    /// only on a change.
    pub fn set_held_keys(&self, keys: u128) {
        for (word, bits) in self
            .held_keys
            .iter()
            .zip([keys as u64, (keys >> 64) as u64])
        {
            if word.load(Ordering::Relaxed) != bits {
                word.store(bits, Ordering::Relaxed);
            }
        }
    }

    /// GUI thread: the keys the instrument holds, 0 for none.
    pub fn held_keys(&self) -> u128 {
        let word = |i: usize| u128::from(self.held_keys[i].load(Ordering::Relaxed));
        word(0) | word(1) << 64
    }

    /// Audio thread, once per block: the plugin must not sleep.
    pub fn keep_awake(&self) -> bool {
        self.keep_awake.load(Ordering::Relaxed)
    }

    /// Whether the plugin sleeps now (`plugin_sleep.rs`).
    pub fn is_asleep(&self) -> bool {
        self.asleep.load(Ordering::Relaxed)
    }

    /// Audio thread, once per block (single writer): the gain the plugin
    /// applied, stamped with the spectrum tap's `frames_pushed` after that
    /// block. Wait-free, no allocation.
    pub fn push_gain(&self, frames: u64, gain_db: f32) {
        let head = self.gain_ring.head.load(Ordering::Relaxed);
        self.gain_ring.slots[head as usize % GAIN_TRACE_BLOCKS]
            .store(pack_gain(frames, gain_db), Ordering::Relaxed);
        self.gain_ring.head.store(head + 1, Ordering::Release);
    }

    /// The last `GAIN_TRACE_BLOCKS` blocks' gain, oldest first (GUI, once
    /// per frame). Entries the audio thread overwrote while this copied
    /// are left out, never torn.
    pub fn gain_trace(&self) -> GainTrace {
        let ring = &self.gain_ring;
        let before = ring.head.load(Ordering::Acquire);
        let count = (before as usize).min(GAIN_TRACE_BLOCKS);
        let first = before - count as u64;
        let mut entries: Vec<(u64, f32)> = (first..before)
            .map(|i| {
                unpack_gain(ring.slots[i as usize % GAIN_TRACE_BLOCKS].load(Ordering::Relaxed))
            })
            .collect();
        let after = ring.head.load(Ordering::Acquire);
        // Writes up to entry `after` (the last one maybe half-way) have
        // landed on the slots of entries `<= after - GAIN_TRACE_BLOCKS`.
        let lapped = if after > before {
            (after + 1).saturating_sub(GAIN_TRACE_BLOCKS as u64)
        } else {
            first
        };
        let skip = (lapped.saturating_sub(first) as usize).min(entries.len());
        entries.drain(..skip);
        // The write that was under way when `after` was read, if it hit
        // the oldest slot, left a newer stamp at the front.
        while entries.len() > 1 && entries[0].0 > entries[1].0 {
            entries.remove(0);
        }
        GainTrace { entries }
    }

    /// Reads and clears the dirty flag.
    pub fn take_params_dirty(&self) -> bool {
        self.params_dirty.swap(false, Ordering::AcqRel)
    }

    pub fn sampler_playhead(&self) -> Option<f32> {
        self.sampler_playhead.get()
    }

    pub fn set_sampler_playhead(&self, v: Option<f32>) {
        self.sampler_playhead.set(v);
    }

    pub fn gain_reduction_db(&self) -> Option<f32> {
        self.gain_reduction_db.get()
    }

    pub fn set_gain_reduction_db(&self, v: Option<f32>) {
        self.gain_reduction_db.set(v);
    }

    pub fn input_level_db(&self) -> Option<f32> {
        self.input_level_db.get()
    }

    pub fn set_input_level_db(&self, v: Option<f32>) {
        self.input_level_db.set(v);
    }

    /// `None` also for a makeup of exactly 0 dB, which the meter
    /// extension cannot tell from "not reported".
    pub fn makeup_db(&self) -> Option<f32> {
        self.makeup_db.get()
    }

    pub fn set_makeup_db(&self, v: Option<f32>) {
        self.makeup_db.set(v);
    }

    pub fn sweep(&self) -> Option<f32> {
        self.sweep.get()
    }

    pub fn set_sweep(&self, v: Option<f32>) {
        self.sweep.set(v);
    }

    /// The envelope's phase as of the end of one block, paired with that
    /// block's stamp (`publish_envelope_stamp`); never a mix of blocks.
    pub fn envelope_phase(&self) -> Option<EnvelopeReading> {
        loop {
            let before = self.envelope_seq.load(Ordering::Acquire);
            if before % 2 == 1 {
                std::hint::spin_loop();
                continue;
            }
            let present = self.envelope_published_present.load(Ordering::Relaxed);
            let reading = EnvelopeReading {
                phase: self.envelope_published_phase.get(),
                cycle_samples: self.envelope_published_cycle_samples.get(),
                frames: self.envelope_published_frames.load(Ordering::Relaxed),
            };
            fence(Ordering::Acquire);
            if self.envelope_seq.load(Ordering::Relaxed) == before {
                return present.then_some(reading);
            }
        }
    }

    /// Audio thread, right after the plugin's `process`: its phase and
    /// cycle length. Reaches the GUI with `publish_envelope_stamp`.
    pub fn set_envelope_phase(&self, v: Option<(f32, f32)>) {
        self.envelope_cycle_samples.set(v.map(|(_, len)| len));
        self.envelope_phase.set(v.map(|(phase, _)| phase));
    }

    /// Audio thread, once that block's frames are in the spectrum tap:
    /// publishes the phase `set_envelope_phase` stored together with
    /// `frames`, the tap's `frames_pushed` after the block, so a panel
    /// can place every tap frame on the cycle exactly. Only the writer
    /// thread of this instance may call it (one writer).
    pub fn publish_envelope_stamp(&self, frames: u64) {
        let reading = self
            .envelope_phase
            .get()
            .zip(self.envelope_cycle_samples.get());
        let seq = self.envelope_seq.load(Ordering::Relaxed);
        self.envelope_seq
            .store(seq.wrapping_add(1), Ordering::Relaxed);
        fence(Ordering::Release);
        self.envelope_published_present
            .store(reading.is_some(), Ordering::Relaxed);
        if let Some((phase, cycle_samples)) = reading {
            self.envelope_published_phase.set(phase);
            self.envelope_published_cycle_samples.set(cycle_samples);
            self.envelope_published_frames
                .store(frames, Ordering::Relaxed);
        }
        self.envelope_seq
            .store(seq.wrapping_add(2), Ordering::Release);
    }

    pub fn luthier(&self) -> Option<LuthierReadout> {
        if !self.luthier_present.load(Ordering::Acquire) {
            return None;
        }
        let [voices, voice_cap, events_dropped, runaway_voices, network_resets, fdtd_fallbacks, hard_cuts, key_vel_detached, overload_steals, sym_replacements] =
            std::array::from_fn(|i| self.luthier_counts[i].load(Ordering::Relaxed));
        Some(LuthierReadout {
            voices,
            voice_cap,
            budget_used_ns: self.luthier_budget_used_ns.get(),
            budget_ns: self.luthier_budget_ns.get(),
            events_dropped,
            runaway_voices,
            network_resets,
            fdtd_fallbacks,
            hard_cuts,
            key_vel_detached,
            key_vel_share: std::array::from_fn(|k| self.luthier_key_vel_share[k].get()),
            overload_steals,
            sym_replacements,
            rattle_impacts_per_s: self.luthier_impacts_per_s.get(),
        })
    }

    pub fn set_luthier(&self, r: Option<LuthierReadout>) {
        match r {
            Some(r) => {
                for (atomic, count) in self.luthier_counts.iter().zip(r.counts()) {
                    atomic.store(count, Ordering::Relaxed);
                }
                self.luthier_budget_used_ns.set(r.budget_used_ns);
                self.luthier_budget_ns.set(r.budget_ns);
                self.luthier_impacts_per_s.set(r.rattle_impacts_per_s);
                for (atomic, share) in self.luthier_key_vel_share.iter().zip(r.key_vel_share) {
                    atomic.set(share);
                }
                self.luthier_present.store(true, Ordering::Release);
            }
            None => self.luthier_present.store(false, Ordering::Release),
        }
    }

    /// `None` without Zuiver's readout extension, or before its first block.
    pub fn zuiver(&self) -> Option<ZuiverReadout> {
        if !self.zuiver_present.load(Ordering::Acquire) {
            return None;
        }
        Some(ZuiverReadout {
            voiced: self.zuiver_voiced.load(Ordering::Relaxed),
            heard_hz: self.zuiver_heard_hz.get(),
            output_hz: self.zuiver_output_hz.get(),
            held: self.zuiver_held.load(Ordering::Relaxed),
            latched: self.zuiver_latched.load(Ordering::Relaxed),
            lingering: std::array::from_fn(|i| self.zuiver_lingering[i].load(Ordering::Relaxed)),
        })
    }

    pub fn set_zuiver(&self, r: Option<ZuiverReadout>) {
        match r {
            Some(r) => {
                self.zuiver_voiced.store(r.voiced, Ordering::Relaxed);
                self.zuiver_heard_hz.set(r.heard_hz);
                self.zuiver_output_hz.set(r.output_hz);
                self.zuiver_held.store(r.held, Ordering::Relaxed);
                self.zuiver_latched.store(r.latched, Ordering::Relaxed);
                for (cell, share) in self.zuiver_lingering.iter().zip(r.lingering) {
                    cell.store(share, Ordering::Relaxed);
                }
                self.zuiver_present.store(true, Ordering::Release);
            }
            None => self.zuiver_present.store(false, Ordering::Release),
        }
    }
}

/// Which param the main thread reads back next for a plugin that reported
/// its own param changes (`NativeGui::next_dirty_param`), CLAP and VST3
/// alike: the ids `PluginReadouts::param_changed` queued come first, one
/// read each; a full pass (`take_params_dirty`, when more changed than that
/// queue holds) covers every param once, starting where the last read left
/// off, so a frame's read budget (`SlimphonicApp::poll_plugin_params`) never
/// leaves the high params of a large plugin unread. The dirty bit is taken
/// when a pass starts, so a change reported mid-pass starts another pass
/// after it. Also the instance's id-to-index lookup. Main thread only.
pub(crate) struct DirtyParamCursor {
    index_by_id: std::collections::HashMap<u32, usize>,
    count: usize,
    /// Where the next pass read starts.
    resume_index: usize,
    /// Reads the current pass still has (0 = no pass running).
    pass_remaining: usize,
}

impl DirtyParamCursor {
    /// A cursor over `param_ids` (the format's own ids, by param index).
    pub(crate) fn new(param_ids: &[u32]) -> Self {
        Self {
            index_by_id: param_ids
                .iter()
                .enumerate()
                .map(|(index, &id)| (id, index))
                .collect(),
            count: param_ids.len(),
            resume_index: 0,
            pass_remaining: 0,
        }
    }

    /// The param index the plugin's id `id` names.
    pub(crate) fn index_of(&self, id: u32) -> Option<usize> {
        self.index_by_id.get(&id).copied()
    }

    /// The next param to read back, or `None` once nothing is left. An id
    /// not in the list is skipped.
    pub(crate) fn next(&mut self, readouts: &PluginReadouts) -> Option<usize> {
        if self.count == 0 {
            return None;
        }
        if self.pass_remaining == 0 {
            while let Some(id) = readouts.take_changed_param() {
                if let Some(index) = self.index_of(id) {
                    return Some(index);
                }
            }
            if !readouts.take_params_dirty() {
                return None;
            }
            self.pass_remaining = self.count;
        }
        let index = self.resume_index % self.count;
        self.resume_index = (index + 1) % self.count;
        self.pass_remaining -= 1;
        Some(index)
    }
}

#[cfg(test)]
mod tests {
    use super::AudioGuard;

    #[test]
    fn a_nan_or_an_infinity_at_any_position_is_not_sane() {
        for len in [1usize, 7, 8, 9, 16, 21, 1024] {
            assert!(AudioGuard::is_sane(&vec![0.25; len]));
            for at in 0..len {
                for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                    let mut block = vec![0.25; len];
                    block[at] = bad;
                    assert!(!AudioGuard::is_sane(&block), "{bad} at {at} of {len}");
                }
            }
        }
        assert!(AudioGuard::is_sane(&[]));
    }

    #[test]
    fn a_value_above_plus_120_dbfs_trips_the_guard_and_a_loud_valid_block_does_not() {
        // 0 dBFS, ten passes: a full-scale block is nowhere near the bound.
        let loud: Vec<f32> = (0..64)
            .map(|i| if i % 2 == 0 { 1.0 } else { -1.0 })
            .collect();
        let (guard, bad_blocks) = (AudioGuard::default(), AtomicU64::new(0));
        for _ in 0..10 {
            let mut block = loud.clone();
            assert!(!guard.screen(&mut block, 2, &bad_blocks));
            assert_eq!(block, loud);
        }
        assert_eq!(bad_blocks.load(Ordering::Relaxed), 0);
        for at in [0, 5, 63] {
            for bad in [1.0e38, -1.0e38, MAX_SANE_SAMPLE * 1.01] {
                let mut block = loud.clone();
                block[at] = bad;
                assert!(!AudioGuard::is_sane(&block), "{bad} at {at}");
            }
        }
        let mut at_bound = loud.clone();
        at_bound[7] = MAX_SANE_SAMPLE;
        assert!(AudioGuard::is_sane(&at_bound), "the bound itself is valid");
    }

    #[test]
    fn finite_audio_passes_the_guard_bit_for_bit() {
        let edge = [
            0.0,
            -0.0,
            MAX_SANE_SAMPLE,
            -MAX_SANE_SAMPLE,
            f32::MIN_POSITIVE,
            1e-40,
            -1e-40,
            1.0,
            -0.3,
        ];
        let original: Vec<f32> = (0..517)
            .map(|i| edge[i % edge.len()] * [1.0, 0.5][i % 2])
            .collect();
        let mut block = original.clone();
        let bad_blocks = AtomicU64::new(0);
        let guard = AudioGuard::default();
        assert!(!guard.screen(&mut block, 2, &bad_blocks));
        let bits = |v: &[f32]| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
        assert_eq!(bits(&block), bits(&original));
        assert_eq!(bad_blocks.load(Ordering::Relaxed), 0);
        assert!(!guard.take_report());
    }

    #[test]
    fn host_call_rates_cover_the_last_full_second_and_stay_quiet_at_zero() {
        use super::{HostCall, HostCalls};
        use std::time::{Duration, Instant};
        let calls = HostCalls::default();
        let t0 = Instant::now();
        assert_eq!(calls.rates_at(t0), None);
        for _ in 0..6 {
            calls.note(HostCall::Callback);
        }
        calls.note(HostCall::Flush);
        assert_eq!(calls.rates_at(t0 + Duration::from_millis(500)), None);
        assert_eq!(
            calls.rates_at(t0 + Duration::from_secs(2)),
            Some([1, 3, 0, 0, 0])
        );
        assert_eq!(calls.count(HostCall::Flush), 1);
        assert_eq!(calls.rates_at(t0 + Duration::from_secs(4)), None);
    }

    use super::*;

    #[test]
    fn optional_floats_round_trip_through_nan() {
        let r = PluginReadouts::default();
        assert_eq!(r.sampler_playhead(), None);
        r.set_sampler_playhead(Some(0.25));
        assert_eq!(r.sampler_playhead(), Some(0.25));
        r.set_sampler_playhead(None);
        assert_eq!(r.sampler_playhead(), None);
    }

    #[test]
    fn params_dirty_is_cleared_by_take() {
        let r = PluginReadouts::default();
        assert!(!r.take_params_dirty());
        r.mark_params_dirty();
        assert!(r.take_params_dirty());
        assert!(!r.take_params_dirty());
    }

    /// Ids come out in order, a repeat of the last queued id is folded
    /// into it, and a full ring falls back to a full pass.
    #[test]
    fn changed_params_queue_in_order_fold_repeats_and_overflow_to_dirty() {
        let r = PluginReadouts::default();
        assert_eq!(r.take_changed_param(), None);
        r.param_changed(7);
        r.param_changed(7);
        r.param_changed(9);
        r.param_changed(7);
        assert_eq!(r.take_changed_param(), Some(7));
        assert_eq!(r.take_changed_param(), Some(9));
        assert_eq!(r.take_changed_param(), Some(7));
        assert_eq!(r.take_changed_param(), None);
        assert!(!r.take_params_dirty());

        for id in 0..CHANGED_PARAMS_CAPACITY {
            r.param_changed(id);
        }
        assert!(!r.take_params_dirty(), "exactly full still fits");
        r.param_changed(CHANGED_PARAMS_CAPACITY);
        assert!(r.take_params_dirty(), "one more asks for a full pass");
        let drained: Vec<u32> = std::iter::from_fn(|| r.take_changed_param()).collect();
        assert_eq!(drained, (0..CHANGED_PARAMS_CAPACITY).collect::<Vec<_>>());
        // The indices wrap: it keeps working past its capacity.
        r.param_changed(1000);
        assert_eq!(r.take_changed_param(), Some(1000));
    }

    #[test]
    fn the_gain_trace_ring_keeps_the_last_256_blocks_in_order() {
        let r = PluginReadouts::default();
        assert!(r.gain_trace().entries.is_empty());
        r.push_gain(512, 3.25);
        r.push_gain(1024, -7.5);
        assert_eq!(r.gain_trace().entries, vec![(512, 3.25), (1024, -7.5)]);

        for block in 1..=(GAIN_TRACE_BLOCKS as u64 + 40) {
            r.push_gain(block * 512, (block % 20) as f32 - 10.0);
        }
        let trace = r.gain_trace();
        assert_eq!(trace.entries.len(), GAIN_TRACE_BLOCKS);
        let newest = GAIN_TRACE_BLOCKS as u64 + 40;
        let first = newest - GAIN_TRACE_BLOCKS as u64 + 1;
        for (k, &(frames, db)) in trace.entries.iter().enumerate() {
            let block = first + k as u64;
            assert_eq!((frames, db), (block * 512, (block % 20) as f32 - 10.0));
        }
        assert_eq!(trace.newest_frames(), Some(newest * 512));
    }

    #[test]
    fn gain_survives_the_packing_at_its_extremes() {
        let r = PluginReadouts::default();
        r.push_gain(7, -400.0);
        r.push_gain(GAIN_FRAMES_MASK, 400.0);
        let entries = r.gain_trace().entries;
        assert_eq!(entries[0], (7, -327.68));
        assert_eq!(entries[1], (GAIN_FRAMES_MASK, 327.67));
    }
}
