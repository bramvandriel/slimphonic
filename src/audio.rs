use crate::lock::LockIgnorePoison;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use crate::effects::EffectChain;
use crate::instrument::Instrument;

/// The default/minimum loop length, in bars, used until the song's own
/// content asks for more — see `AudioEngine::set_loop_length_beats`. A
/// track's real length isn't capped at this any more; a song with
/// nothing placed past here (or nothing placed at all) still loops
/// over a full, sensible-looking pattern instead of an unhelpfully
/// tiny or zero-length one.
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

/// A single, independent one-shot audio-file preview voice — the
/// Browser's Samples tab auditioning a WAV directly (select it, hear
/// it), completely separate from the song's own tracks/transport: no
/// track, no Sampler instrument, nothing else touched. Real-time
/// safety: the GUI thread only ever replaces `buffer` (`try_lock`-
/// guarded) and flips `playing`; the audio thread only ever `try_lock`s
/// to read it, same convention as every other cross-thread state in
/// this file.
pub struct PreviewPlayer {
    buffer: Mutex<Option<Arc<AudioBuffer>>>,
    position_frames: AtomicU64,
    playing: AtomicBool,
}

impl PreviewPlayer {
    fn new() -> Self {
        Self {
            buffer: Mutex::new(None),
            position_frames: AtomicU64::new(0),
            playing: AtomicBool::new(false),
        }
    }

    /// Starts playing `buffer` from the very beginning, replacing
    /// whatever was previewing before (if anything) — the Samples tab's
    /// own "clicked a row, or arrow-keyed to a new one" behavior.
    fn play(&self, buffer: Arc<AudioBuffer>) {
        *self.buffer.lock_ignore_poison() = Some(buffer);
        self.position_frames.store(0, Ordering::Relaxed);
        self.playing.store(true, Ordering::Relaxed);
    }

    /// Audio-thread side: mixes (adds) this voice's next `output.len() /
    /// channels` frames starting from its current position, advancing
    /// it — auto-stops once the buffer is exhausted, since this is a
    /// one-shot preview, never a loop. `>2` output channels beyond the
    /// buffer's own stereo pair get the L/R average, matching
    /// `ClapEffect::process`'s own convention for the same situation.
    fn process_into(&self, output: &mut [f32], channels: usize) {
        if channels == 0 || !self.playing.load(Ordering::Relaxed) {
            return;
        }
        let Ok(guard) = self.buffer.try_lock_ignore_poison() else {
            return;
        };
        let Some(buffer) = guard.as_ref() else { return };
        let frame_count = output.len() / channels;
        let mut pos = self.position_frames.load(Ordering::Relaxed) as usize;
        let mut finished = false;
        for frame in 0..frame_count {
            if pos >= buffer.frames {
                finished = true;
                break;
            }
            let (l, r) = (buffer.samples[pos * 2], buffer.samples[pos * 2 + 1]);
            let base = frame * channels;
            output[base] += l;
            if channels >= 2 {
                output[base + 1] += r;
            }
            for sample in output[base + 2.min(channels)..base + channels].iter_mut() {
                *sample += (l + r) * 0.5;
            }
            pos += 1;
        }
        self.position_frames.store(pos as u64, Ordering::Relaxed);
        if finished {
            self.playing.store(false, Ordering::Relaxed);
        }
    }
}

/// A note from a channel's piano roll, mirrored here from the GUI-side
/// `piano_roll::MidiNote` list every frame so the audio thread can trigger
/// it during playback without ever touching GUI state directly.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlacedMidiNote {
    pub note: u8,
    pub start_beat: f32,
    pub length_beats: f32,
    pub velocity: u8,
}

/// One placed sample clip, mirrored here from the GUI-side
/// `SampleClipInstance` list every frame — the audio thread's own
/// counterpart to `PlacedMidiNote`, triggering the track's (bundled
/// Sampler) instrument the same way, just always at a fixed unpitched
/// note/velocity instead of whatever a piano-roll note specifies, and
/// carrying the extra fields the Sampler's "Start Offset" param needs to
/// start playback partway into the sample rather than always at frame 0
/// (a trimmed clip's own left edge, or the transport starting/seeking to
/// somewhere already inside the clip's span — see `mix_callback`'s own
/// trigger loop for exactly how these combine).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlacedSampleNote {
    pub start_beat: f32,
    pub length_beats: f32,
    /// How far into the referenced sample's own beat-0-relative content
    /// this instance's playback window begins — `SampleClipInstance::
    /// trim_start`, carried straight through.
    pub trim_start_beats: f32,
    /// The referenced library sample's own full length, in beats — the
    /// audio thread has no access to `SlimphonyApp::sample_library` to
    /// look this up itself, so the GUI-side flattening pass includes it
    /// directly; used purely to normalize a beat offset into the 0..1
    /// fraction the Sampler's "Start Offset" param expects.
    pub natural_length_beats: f32,
}

/// Fixed MIDI note/velocity every `PlacedSampleNote` triggers at — a
/// sample clip plays its own recorded pitch, not a piano-roll note, so
/// there's nothing for these to actually vary; `ROOT_NOTE`/full velocity
/// just keeps the Sampler's own pitch-shift math (rate 1.0 at its own
/// root note) a no-op. Matches the Sampler C plugin's own `ROOT_NOTE`
/// (C5/72).
const SAMPLE_CLIP_TRIGGER_NOTE: u8 = 72;

/// Per-channel state shared between the GUI and the audio callback thread.
/// Knob values are plain atomics so the callback never blocks on them; the
/// clip list is a `Mutex` because it only changes when a file is loaded
/// (rare), and the callback skips a track for one buffer via `try_lock`
/// rather than ever waiting on it.
pub struct TrackHandle {
    /// This track's stable identity — the same `u64` as the GUI-side
    /// `Track::id` it belongs to (`main.rs` assigns it once, at
    /// construction, and it never changes). Set once here specifically
    /// so the audio thread can resolve a `parameters::ParameterId`
    /// (`PluginParam(ParameterOwner::TrackStrip(id), ..)`) back to
    /// *this* handle for automation's own per-block writes, without
    /// needing the full GUI-side `Track` struct it otherwise has no
    /// access to — see `mix_callback`'s automation-evaluation pass.
    id: u64,
    input_gain_bits: AtomicU32,
    /// This track's own built-in Volume/Pan knobs — `effects::
    /// EffectControl`-shaped (`plans/Y.DawNativeControlsAsClapPlugins.md`),
    /// the same shape a hosted plugin's own parameter already is,
    /// rather than a pair of dedicated atomics + a pair of dedicated
    /// "is this user-controlled" flags. Addressed as `parameters::
    /// ParameterId::PluginParam(ParameterOwner::TrackStrip(id), 0|1)`
    /// (0 = Volume, 1 = Pan — see that variant's own doc comment for why
    /// that mapping is fixed) — `mix_callback`'s automation-evaluation
    /// pass writes into these through the exact same `EffectControl::
    /// apply_automated_percent` a hosted plugin's own `PluginParam`
    /// target already uses, including the same manual-drag-wins gate
    /// (`EffectControl::user_controlled`, set from `ui/mixer.rs`'s own
    /// knob call sites). `pub` for the same reason `effects` below is:
    /// GUI code (`ui/mixer.rs`, `parameters::track_volume`/`track_pan`)
    /// reaches directly into it.
    pub volume_control: crate::effects::EffectControl,
    pub pan_control: crate::effects::EffectControl,
    muted: AtomicBool,
    /// This channel's piano-roll notes, resynced wholesale from the GUI
    /// every frame (cheap enough at hobby-project note counts) rather than
    /// diffed — read only by the audio thread's own trigger logic.
    pub midi_notes: Mutex<Vec<PlacedMidiNote>>,
    /// Same idea as `midi_notes`, for a `TrackKind::Sample` track's
    /// placed sample clips — empty (and never checked) for any other
    /// kind of track, so this costs nothing beyond one always-empty
    /// `Vec` for every non-Sample track.
    pub sample_notes: Mutex<Vec<PlacedSampleNote>>,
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
    /// Per-pitch: the absolute playhead sample piano-roll/sample-clip
    /// *playback scheduling* (never live MIDI input or the test-note
    /// button — neither of those has a "due at" concept, they release
    /// on their own explicit note-off instead) considers this pitch's
    /// own currently-sounding note due to receive its `note_off` —
    /// frozen the moment that note's own onset actually fires, from
    /// whichever tempo was live *then*, rather than recomputed from
    /// whatever tempo happens to be live on some later block. Without
    /// this, a tempo change (or, in principle, a seek) landing between
    /// a note's onset and its originally-computed offset could
    /// retroactively move that offset *behind* the current block,
    /// which the plain "does end_sample fall in this exact block"
    /// check happening fresh every block could then simply never
    /// match again — a note stuck on for the rest of the session
    /// (confirmed live; see `plans/V.LatencyTempoMidStreamChanges.md`
    /// part 2). `i64::MAX` ("no note-off scheduled for this pitch")
    /// otherwise. `mix_callback`'s own note-off sweep is what reads
    /// this; see that function's own doc comment for the full
    /// mechanism. Parallel array to `active_notes`, same lock-free
    /// reasoning.
    scheduled_off_sample: [AtomicI64; 128],
    /// This channel's insert-effect chain, run on its own rendered signal
    /// combined with anything routed in (see `received_input`), before
    /// it's forwarded onward — see `effects::EffectChain`.
    pub effects: EffectChain,
    /// Every other track this one's processed signal fans out to, each
    /// with its own gain (0..100), in addition to (or instead of) master
    /// — see `routes_to_master`/`master_gain_bits`. Any track can be a
    /// destination now (not just a designated "bus"), so this doubles as
    /// the audio engine's routing graph: `mix_callback` topologically
    /// orders every callback so a track is only rendered once everything
    /// routed into it has already arrived. Read fresh each callback via
    /// `try_lock`, same pattern as every other cross-thread field here.
    route_targets: Mutex<Vec<(Arc<TrackHandle>, f32)>>,
    /// Whether this track's processed signal also goes straight to
    /// master, independent of (and possibly in addition to)
    /// `route_targets` — a track can do both at once (1-to-N fan-out).
    routes_to_master: AtomicBool,
    /// This track's own gain (0..100) on its direct-to-master connection,
    /// meaningful only while `routes_to_master` is set — the master-bound
    /// counterpart to each entry's own gain in `route_targets`, since
    /// Master isn't itself a `TrackHandle` in the mix graph.
    master_gain_bits: AtomicU32,
    /// Accumulator for every other track that names this one in its
    /// `route_targets` — cleared at the start of each callback, summed
    /// into as each upstream track is processed in topological order
    /// (each contribution already scaled by that specific edge's own
    /// gain), folded directly into this track's own signal right before
    /// its own effects chain runs. Only ever touched by the audio thread
    /// itself, but a `Mutex` (not a plain `Vec` behind a raw pointer) so
    /// `TrackHandle` stays `Send + Sync` the same way every other
    /// per-track buffer here does.
    received_input: Mutex<Vec<f32>>,
    /// This track's own most recent block, post-effects but *pre-fader*
    /// — what any other track's sidechain-aware effect slot actually
    /// reads when it names this track as its `EffectSlot::
    /// sidechain_source` (`plans/P.Sidechain.md`). Deliberately pre-
    /// fader/pan (unlike `level_dbfs_bits`, which is post-): a track
    /// dedicated to feeding a sidechain is conventionally pulled to
    /// zero on its own output fader so it doesn't also sum into the
    /// audible mix (FL Studio's own convention, and the user's own
    /// suggestion here) — tapping the post-fader signal would make
    /// that convention silence the detector too, defeating the whole
    /// point. Written unconditionally every block (cheap at this
    /// buffer size, same "a few tiny allocations/copies are fine here"
    /// tolerance the routing graph itself already accepts) rather than
    /// only when something's actually connected, so there's no separate
    /// invalidation story for a Routing-tab connection made mid-song.
    sidechain_tap: Mutex<Vec<f32>>,
    /// This track's own post-fader/pan peak level, in dBFS, from the most
    /// recent audio block — see `mix_callback`'s own write site. Read by
    /// the mixer's volume-knob VU meter (`ui/mixer.rs`); `NEG_INFINITY`
    /// (silence) until the first block ever runs.
    level_dbfs_bits: AtomicU32,
    /// Plugin-delay-compensation: this track's own final (post-fader/
    /// pan) output is pushed through these before being distributed to
    /// master/routed targets, delayed by however many samples keeps it
    /// time-aligned with whichever track in the current mix carries the
    /// most cumulative plugin latency — see `mix_callback`'s own pre-
    /// pass for the full reasoning. `Mutex`-wrapped like `received_
    /// input` above purely for `Send`/`Sync` consistency (only the
    /// audio thread ever actually touches this, `try_lock`'d the same
    /// defensively-never-block way), sized once at construction to
    /// `MAX_COMPENSATION_SAMPLES` rather than resized live — resizing
    /// on the audio thread would allocate.
    compensation_delay_l: Mutex<delay_line::DelayLine>,
    compensation_delay_r: Mutex<delay_line::DelayLine>,
    /// This track's own instrument's most recent block's CPU load —
    /// same "wall-clock used against this block's own real-time budget"
    /// percentage `effects::EffectSlot::cpu_load` computes for an
    /// effect-chain slot, just for the one `Instrument::render` call a
    /// track's instrument slot gets instead (see `mix_callback`'s own
    /// write site). `0.0` for a track with no instrument loaded.
    instrument_cpu_load_bits: AtomicU32,
    /// Whether this track's own hosted instrument implements `clap.gui`
    /// — cached forever after the first successful check, exposed via
    /// `gui_supported_cache()` below. See `effects::EffectSlot::gui_
    /// supported_cache`'s own doc comment for why a per-frame `try_
    /// lock` into `instrument` for this specific value was a real bug,
    /// not just a missed optimization: a transient lock failure used to
    /// read as "no GUI," which fed straight into hiding an already-
    /// embedded native GUI window for that one frame.
    gui_supported_cache: std::sync::OnceLock<bool>,
    /// This track's own hosted CLAP instrument's `clap.gui` embedding
    /// state, kept behind its own mutex — completely independent of
    /// `instrument` above, and never touched by `render()`/`process()`.
    /// See `clap_host::ClapGuiState`'s own doc comment for why this
    /// split exists: before it, every `gui_*` call from `ui/effects_ui.
    /// rs` needed the *same* lock the audio thread holds for the whole
    /// duration of that instrument's own `process()` call, and losing
    /// that race often enough (a CPU-heavy plugin like Vital) is what
    /// read as its native GUI window flickering/rebuilding. Kept in
    /// lockstep with `instrument` by `set_instrument`, the sole place
    /// either ever gets replaced — see that method's own doc comment.
    /// `None` for any non-CLAP instrument (or no instrument at all).
    clap_gui: Mutex<Option<Box<crate::clap_host::ClapGuiState>>>,
    /// Live note/controller events from the MIDI thread and the GUI,
    /// drained by the audio thread while it holds `instrument` — see
    /// `live_events`. Nothing outside the callback locks `instrument`
    /// for a live event any more.
    live_events: crate::live_events::LiveEventQueue,
    /// The current instrument's lock-free GUI readouts (Sampler
    /// playhead). Replaced only by `set_instrument`; the audio thread
    /// never touches this mutex.
    readouts: Mutex<Arc<crate::plugin_readouts::PluginReadouts>>,
    /// GUI-side cache of the instrument's `clap.note-name` list, which
    /// only changes when the GUI itself loads a pad or renames one
    /// (`invalidate_note_names`). Filled via `try_lock` so a miss on a
    /// busy frame just retries next frame.
    note_names_cache: Mutex<Option<Vec<crate::clap_host::ClapNoteNameEntry>>>,
    /// GUI-side copies of what was last published into `midi_notes`/
    /// `sample_notes`/`route_targets`, so the per-frame `set_*` calls
    /// only take the audio-shared mutex when something actually changed
    /// (see `publish_if_changed`). The audio thread never touches these.
    midi_notes_shadow: Mutex<Vec<PlacedMidiNote>>,
    sample_notes_shadow: Mutex<Vec<PlacedSampleNote>>,
    route_targets_shadow: Mutex<Vec<(Arc<TrackHandle>, f32)>>,
    /// The fader/pan gain pair the previous block *ended* on, `NaN`
    /// until the first block — written only by the audio thread, so a
    /// fader move ramps linearly across the next block instead of
    /// stepping (zipper noise). See `ramp_gain`.
    last_gain_l_bits: AtomicU32,
    last_gain_r_bits: AtomicU32,
    /// Whether the current instrument implements `clap.preset-load`;
    /// read once in `set_instrument` so the editor doesn't lock
    /// `instrument` every frame to ask.
    instrument_preset_load_supported: AtomicBool,
}

/// Tears down (but doesn't yet deallocate) `clap_gui`'s own `clap.gui`
/// resources, if any — needs `instrument`'s `plugin_ptr` still valid,
/// i.e. must run *before* `instrument` itself is dropped. Actual
/// deallocation of `clap_gui`'s own memory is deliberately left to
/// plain field-declaration-order drop afterward (`instrument` is
/// declared well above `clap_gui`, so it drops — and fully tears the
/// plugin down via `ClapInstrument::drop` — first): freeing `clap_gui`
/// any earlier leaves `self.host_data.gui` (a raw pointer into its own
/// memory, read by every `clap.gui`/`clap.timer-support`/`clap.undo`/
/// `clap.preset-load` host callback) dangling while the plugin can
/// still legitimately reach it — a well-behaved plugin's own
/// `stop_processing`/`deactivate`/`destroy` routinely makes exactly
/// one of those calls as part of its own shutdown (unregistering a
/// `clap.timer-support` timer, say). Confirmed as a real, reproducible
/// use-after-free crash inside a real plugin's own `destroy()`, not a
/// theoretical concern — see `ClapInstrument::drop`'s own doc comment,
/// which needs the identical two-phase ("destroy now, deallocate only
/// once the plugin is fully gone") handling for the exact same reason.
/// `set_instrument` needs its own explicit version of this same
/// two-phase handling too, since replacing `self.instrument`'s value
/// (rather than the whole `TrackHandle` going away) can't rely on
/// field-declaration order at all.
impl Drop for TrackHandle {
    fn drop(&mut self) {
        if let Some(gui_state) = self.clap_gui.lock_ignore_poison().as_mut() {
            gui_state.destroy_if_created();
        }
    }
}

/// Generous headroom for realistic plugin latency (a linear-phase EQ's
/// own oversampled/FFT latency typically runs from a few hundred to a
/// few thousand samples) — see `TrackHandle::compensation_delay_l`/`_r`.
/// A plugin latent enough to exceed this gets a stale-but-valid
/// compensation read rather than a crash (`DelayLine::read`'s own
/// clamp), the same graceful-degradation behavior every other delay
/// line in this codebase already has for an out-of-range request.
const MAX_COMPENSATION_SAMPLES: usize = 65_536;

impl TrackHandle {
    pub fn new(id: u64) -> Arc<Self> {
        Arc::new(Self {
            id,
            input_gain_bits: AtomicU32::new(100f32.to_bits()),
            volume_control: crate::effects::EffectControl::new(
                "Volume".to_string(),
                Arc::new(crate::atomic_value::AtomicF32::new(crate::DEFAULT_VOLUME)),
                0.0,
                crate::VOLUME_MAX,
                crate::DEFAULT_VOLUME,
            ),
            pan_control: crate::effects::EffectControl::new(
                "Pan".to_string(),
                Arc::new(crate::atomic_value::AtomicF32::new(crate::DEFAULT_PAN)),
                0.0,
                100.0,
                crate::DEFAULT_PAN,
            ),
            muted: AtomicBool::new(false),
            midi_notes: Mutex::new(Vec::new()),
            sample_notes: Mutex::new(Vec::new()),
            instrument: Mutex::new(None),
            active_notes: std::array::from_fn(|_| AtomicBool::new(false)),
            scheduled_off_sample: std::array::from_fn(|_| AtomicI64::new(i64::MAX)),
            effects: EffectChain::new(),
            route_targets: Mutex::new(Vec::new()),
            routes_to_master: AtomicBool::new(true),
            master_gain_bits: AtomicU32::new(100f32.to_bits()),
            received_input: Mutex::new(Vec::new()),
            sidechain_tap: Mutex::new(Vec::new()),
            level_dbfs_bits: AtomicU32::new(f32::NEG_INFINITY.to_bits()),
            compensation_delay_l: Mutex::new(delay_line::DelayLine::new(
                MAX_COMPENSATION_SAMPLES + 8,
            )),
            compensation_delay_r: Mutex::new(delay_line::DelayLine::new(
                MAX_COMPENSATION_SAMPLES + 8,
            )),
            instrument_cpu_load_bits: AtomicU32::new(0f32.to_bits()),
            gui_supported_cache: std::sync::OnceLock::new(),
            clap_gui: Mutex::new(None),
            live_events: crate::live_events::LiveEventQueue::new(),
            readouts: Mutex::new(Arc::new(Default::default())),
            note_names_cache: Mutex::new(None),
            instrument_preset_load_supported: AtomicBool::new(false),
            last_gain_l_bits: AtomicU32::new(f32::NAN.to_bits()),
            last_gain_r_bits: AtomicU32::new(f32::NAN.to_bits()),
            midi_notes_shadow: Mutex::new(Vec::new()),
            sample_notes_shadow: Mutex::new(Vec::new()),
            route_targets_shadow: Mutex::new(Vec::new()),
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
        self.active_notes
            .get(note as usize)
            .map(|c| c.load(Ordering::Relaxed))
            .unwrap_or(false)
    }

    /// `mix_callback`'s own note-scheduling loop only — see `scheduled_
    /// off_sample`'s own doc comment. Freezes `due_at_sample` as the
    /// sample this pitch's currently-triggered note should receive its
    /// `note_off` at, regardless of what tempo is live on any later
    /// block.
    fn schedule_note_off(&self, note: u8, due_at_sample: i64) {
        if let Some(cell) = self.scheduled_off_sample.get(note as usize) {
            cell.store(due_at_sample, Ordering::Relaxed);
        }
    }
    /// Clears a pitch's own scheduled-off deadline once it's actually
    /// fired (or the pitch was never scheduled by playback at all,
    /// where this is just a no-op read/store of the same sentinel).
    fn clear_scheduled_note_off(&self, note: u8) {
        if let Some(cell) = self.scheduled_off_sample.get(note as usize) {
            cell.store(i64::MAX, Ordering::Relaxed);
        }
    }
    fn scheduled_note_off_sample(&self, note: u8) -> i64 {
        self.scheduled_off_sample
            .get(note as usize)
            .map(|c| c.load(Ordering::Relaxed))
            .unwrap_or(i64::MAX)
    }

    /// This track's own instrument's most recent block's CPU load, as a
    /// percentage of that block's real-time budget — see `instrument_
    /// cpu_load_bits`'s own doc comment.
    pub fn instrument_cpu_load_percent(&self) -> f32 {
        load_f32(&self.instrument_cpu_load_bits)
    }

    /// This track's own peak level, in dBFS, from the most recent audio
    /// block — post-instrument, post-routed-in signal, post-effects,
    /// post-fader/pan (i.e. exactly what the mixer's volume knob
    /// represents). `NEG_INFINITY` before the first block has run.
    pub fn level_dbfs(&self) -> f32 {
        load_f32(&self.level_dbfs_bits)
    }

    pub fn set_input_gain(&self, v: f32) {
        store_f32(&self.input_gain_bits, v);
    }
    pub fn set_output_gain(&self, v: f32) {
        self.volume_control.value.set(v);
    }
    pub fn set_pan(&self, v: f32) {
        self.pan_control.value.set(v);
    }

    /// See `volume_control`'s own doc comment for why this lives on
    /// `effects::EffectControl` now, not a dedicated flag here — set/
    /// cleared from the Volume knob's own drag-start/drag-release, per
    /// plans/D.Automation.md section 2. No `is_volume_user_controlled`
    /// getter here (there used to be one): the gate is only ever read
    /// from `EffectControl::apply_automated_percent` now, directly on
    /// `volume_control` itself, the same as any other `PluginParam`
    /// target's own control — nothing outside this file needs to ask a
    /// `TrackHandle` for it specifically anymore.
    pub fn set_volume_user_controlled(&self, v: bool) {
        self.volume_control.set_user_controlled(v);
    }
    /// Same idea as `set_volume_user_controlled`, for the Pan knob.
    pub fn set_pan_user_controlled(&self, v: bool) {
        self.pan_control.set_user_controlled(v);
    }

    /// This track's own output-gain (0..`crate::VOLUME_MAX`) and pan
    /// (0..100, 50 = center) knobs' current live value — the single
    /// source of truth `parameters::Parameter`'s own `PluginParam`
    /// accessor (`parameters::track_volume`/`track_pan`) reads and
    /// writes directly (see that module's own doc comment), same
    /// `EffectControl`s the audio thread's own mix already reads every
    /// block.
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

    /// Replaces the full set of other tracks this one fans out to, each
    /// with its own gain (0..100) — see the `route_targets` field doc
    /// comment.
    pub fn set_route_targets(&self, targets: Vec<(Arc<TrackHandle>, f32)>) {
        let same = |a: &Vec<(Arc<TrackHandle>, f32)>, b: &Vec<(Arc<TrackHandle>, f32)>| {
            a.len() == b.len()
                && a.iter()
                    .zip(b.iter())
                    .all(|(x, y)| Arc::ptr_eq(&x.0, &y.0) && x.1 == y.1)
        };
        publish_if_changed(
            &self.route_targets_shadow,
            &self.route_targets,
            targets,
            same,
        );
    }

    pub fn set_routes_to_master(&self, v: bool) {
        self.routes_to_master.store(v, Ordering::Relaxed);
    }

    /// This track's own gain (0..100) on its direct-to-master connection
    /// — see `master_gain_bits`.
    pub fn set_master_gain(&self, v: f32) {
        store_f32(&self.master_gain_bits, v);
    }

    /// Called every GUI frame; only touches the audio-shared mutex when
    /// the list actually changed (see `publish_if_changed`).
    pub fn set_midi_notes(&self, notes: Vec<PlacedMidiNote>) {
        publish_if_changed(&self.midi_notes_shadow, &self.midi_notes, notes, |a, b| {
            a == b
        });
    }

    pub fn set_sample_notes(&self, notes: Vec<PlacedSampleNote>) {
        publish_if_changed(
            &self.sample_notes_shadow,
            &self.sample_notes,
            notes,
            |a, b| a == b,
        );
    }

    /// The sole place `instrument`/`clap_gui` ever get replaced — see
    /// `clap_gui`'s own field doc comment for why they're linked at all.
    /// Ordering here is deliberately two-phase, not a single swap either
    /// direction:
    /// 1. Tear down (but don't yet deallocate) the *old* `clap_gui`'s
    ///    own `clap.gui` resources — needs the *old* instrument's
    ///    `plugin_ptr` still valid, i.e. must run before that instrument
    ///    is dropped.
    /// 2. Replace `instrument`, dropping the *old* one *now* (`plugin.
    ///    stop_processing`/`deactivate`/`destroy` all run here) — while
    ///    the *old* `clap_gui`'s own memory is still allocated, since a
    ///    well-behaved plugin's own shutdown can still make a host
    ///    callback that reaches it (`clap.timer-support` unregistering a
    ///    timer, say) — freeing it any earlier is a real, reproducible
    ///    use-after-free crash inside the plugin's own `destroy()`, not
    ///    a theoretical concern. See `ClapInstrument::drop`'s own doc
    ///    comment, which needs the identical two-phase handling for the
    ///    exact same reason.
    /// 3. *Now* safe to actually deallocate the *old* `clap_gui`.
    /// 4. Populate `clap_gui` for the *new* instrument, if it's CLAP.
    pub fn set_instrument(&self, instrument: Option<Box<dyn Instrument>>) {
        if let Some(gui_state) = self.clap_gui.lock_ignore_poison().as_mut() {
            gui_state.destroy_if_created();
        }
        let old_instrument =
            std::mem::replace(&mut *self.instrument.lock_ignore_poison(), instrument);
        drop(old_instrument);
        self.clap_gui.lock_ignore_poison().take();
        let mut guard = self.instrument.lock_ignore_poison();
        // Holding `instrument`, this thread is the queue's consumer —
        // stale live events must not reach the new instrument.
        self.live_events.discard_all();
        *self.note_names_cache.lock_ignore_poison() = None;
        match guard.as_mut().and_then(|i| {
            i.as_any_mut()
                .downcast_mut::<crate::clap_host::ClapInstrument>()
        }) {
            Some(clap_instrument) => {
                *self.clap_gui.lock_ignore_poison() = clap_instrument.take_gui_state();
                *self.readouts.lock_ignore_poison() = clap_instrument.readouts();
                self.instrument_preset_load_supported
                    .store(clap_instrument.preset_load_supported(), Ordering::Relaxed);
            }
            None => {
                *self.readouts.lock_ignore_poison() = Arc::new(Default::default());
                self.instrument_preset_load_supported
                    .store(false, Ordering::Relaxed);
            }
        }
    }

    /// The Sampler's playhead as of the last rendered block, `None` when
    /// no voice is active — lock-free (see `plugin_readouts`).
    pub fn sampler_playhead(&self) -> Option<f32> {
        self.readouts.lock_ignore_poison().sampler_playhead()
    }

    /// See `instrument_preset_load_supported`.
    pub fn instrument_preset_load_supported(&self) -> bool {
        self.instrument_preset_load_supported
            .load(Ordering::Relaxed)
    }

    /// The instrument's `clap.note-name` entries, cached — see
    /// `note_names_cache`. Empty (and not cached) if the instrument is
    /// busy rendering this frame.
    pub fn note_names_cached(&self) -> Vec<crate::clap_host::ClapNoteNameEntry> {
        let mut cache = self.note_names_cache.lock_ignore_poison();
        if let Some(names) = cache.as_ref() {
            return names.clone();
        }
        let Ok(mut guard) = self.instrument.try_lock_ignore_poison() else {
            return Vec::new();
        };
        let Some(clap_instrument) = guard.as_mut().and_then(|i| {
            i.as_any_mut()
                .downcast_mut::<crate::clap_host::ClapInstrument>()
        }) else {
            return Vec::new();
        };
        let names = clap_instrument.note_names();
        *cache = Some(names.clone());
        names
    }

    /// Call after loading a pad or renaming one — see `note_names_cache`.
    pub fn invalidate_note_names(&self) {
        *self.note_names_cache.lock_ignore_poison() = None;
    }

    /// Live (MIDI-thread or GUI) note-on: lights the note immediately
    /// and queues it for the audio thread — never locks `instrument`.
    pub fn note_on(&self, note: u8, velocity: u8) {
        self.mark_note_on(note);
        self.live_events
            .push(crate::live_events::LiveEvent::NoteOn { note, velocity });
    }

    pub fn note_off(&self, note: u8) {
        self.mark_note_off(note);
        self.live_events
            .push(crate::live_events::LiveEvent::NoteOff { note });
    }

    /// Hands every queued live event to `instrument` — the audio
    /// thread's own per-block step, also used by `render_for_test`.
    fn drain_live_events(&self, instrument: &mut dyn Instrument) {
        while let Some(event) = self.live_events.pop() {
            match event {
                crate::live_events::LiveEvent::NoteOn { note, velocity } => {
                    instrument.note_on(note, velocity)
                }
                crate::live_events::LiveEvent::NoteOff { note } => instrument.note_off(note),
                crate::live_events::LiveEvent::PitchBend(value) => instrument.pitch_bend(value),
                crate::live_events::LiveEvent::ControlChange { cc, value } => {
                    instrument.control_change(cc, value)
                }
            }
        }
    }

    /// Forwards a live MIDI controller's own pitch wheel to this track's
    /// instrument — same `Instrument::pitch_bend` a clip-bound automation
    /// lane's own Pitch Bend target already drives from the audio thread
    /// (`mix_callback`'s own clip-automation pass); this is the other
    /// caller, from `midi::handle_midi_message` on the MIDI input
    /// callback thread, for a real hardware pitch wheel.
    pub fn pitch_bend(&self, value_14bit: u16) {
        self.live_events
            .push(crate::live_events::LiveEvent::PitchBend(value_14bit));
    }

    /// A live MIDI CC from a hardware controller (`midi::handle_midi_message`).
    pub fn control_change(&self, cc: u8, value: u8) {
        self.live_events
            .push(crate::live_events::LiveEvent::ControlChange { cc, value });
    }

    /// Hard-silences this track's instrument (every voice, release tails
    /// included) and clears its lit-up notes — used by transport Stop and
    /// by app shutdown (`SlimphonyApp::on_exit`), so a still-sounding
    /// plugin never reaches teardown with a live voice.
    ///
    /// `reset` runs first (it clears any *other* still-queued note
    /// events as one of its own side effects, so it has to go before,
    /// not after, the explicit `note_off`s below), then an explicit
    /// `note_off` for every currently-active note — the same event path
    /// a real MIDI key-up already goes through, so it's exercised (and
    /// proven to work) far more often than `reset`'s own CLAP-level
    /// "kill everything" event, belt-and-suspenders alongside it. A
    /// single wildcard "choke everything" event alone turned out not to
    /// reliably silence at least one real plugin (Vital) in practice.
    ///
    /// Finally, if this is a CLAP instrument, flushes those queued
    /// events through a synchronous `process()` call right now rather
    /// than leaving them queued for the real audio thread's next block —
    /// which might not come in time if the app is exiting (see
    /// `SlimphonyApp::on_exit`).
    pub fn reset_instrument(&self) {
        if let Some(instrument) = self.instrument.lock_ignore_poison().as_mut() {
            // Holding `instrument`, this thread is the queue's consumer.
            self.live_events.discard_all();
            instrument.reset();
            for (note, cell) in self.active_notes.iter().enumerate() {
                if cell.load(Ordering::Relaxed) {
                    instrument.note_off(note as u8);
                }
            }
            if let Some(clap_instrument) = instrument
                .as_any_mut()
                .downcast_mut::<crate::clap_host::ClapInstrument>()
            {
                clap_instrument.flush_pending_events();
            }
        }
        for cell in &self.active_notes {
            cell.store(false, Ordering::Relaxed);
        }
    }

    /// A gentler sibling of `reset_instrument`: sends `note_off` for
    /// whatever's currently held, same as `reset_instrument`, but
    /// deliberately skips `Instrument::reset()` (the CLAP `reset()` call
    /// plus the choke event that follows it) — a full DSP-state reset
    /// (filters, oscillators, envelopes, LFOs all forced back to their
    /// startup state) is jarring for some instruments (an evolving pad,
    /// a long release tail, anything with internal timing state) right
    /// as a seamless loop crosses back to the top. Plain note-offs let
    /// the plugin's own release phase (or lack of one) play out
    /// naturally, exactly as it would mid-song, while `stop_instrument`
    /// on the plugin itself never happens — it just keeps running. Used
    /// by `AudioEngine::stop_all_notes` for the loop-wrap case;
    /// `reset_instrument` remains what an explicit, user-initiated Stop
    /// uses, where an immediate hard silence is the expected DAW
    /// behavior.
    pub fn stop_all_notes(&self) {
        if let Some(instrument) = self.instrument.lock_ignore_poison().as_mut() {
            self.live_events.discard_all();
            for (note, cell) in self.active_notes.iter().enumerate() {
                if cell.load(Ordering::Relaxed) {
                    instrument.note_off(note as u8);
                }
            }
            if let Some(clap_instrument) = instrument
                .as_any_mut()
                .downcast_mut::<crate::clap_host::ClapInstrument>()
            {
                clap_instrument.flush_pending_events();
            }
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
        if let Some(instrument) = self.instrument.lock_ignore_poison().as_mut() {
            if let Some(clap_instrument) = instrument
                .as_any_mut()
                .downcast_mut::<crate::clap_host::ClapInstrument>()
            {
                return clap_instrument.load_sample(&buffer);
            }
        }
        false
    }

    /// Runs `f` against this track's instrument if (and only if) it's a
    /// real CLAP plugin — every instrument is, today, but this stays
    /// `Option`-returning rather than assuming so for the same reason
    /// `instrument_load_sample` does. Used by the wrapper window's native
    /// GUI embedding (`ClapInstrument::gui_*`, driven from
    /// `ui/effects_ui.rs`) — `[main-thread]` only, same as
    /// `instrument_load_sample`.
    pub fn with_clap_instrument_mut<R>(
        &self,
        f: impl FnOnce(&mut crate::clap_host::ClapInstrument) -> R,
    ) -> Option<R> {
        let mut guard = self.instrument.lock_ignore_poison();
        let instrument = guard.as_mut()?;
        let clap_instrument = instrument
            .as_any_mut()
            .downcast_mut::<crate::clap_host::ClapInstrument>()?;
        Some(f(clap_instrument))
    }

    /// Runs `f` against this track's own `clap.gui` embedding state, if
    /// its instrument is a real CLAP plugin that's actually been loaded
    /// (`set_instrument` populates `clap_gui` — see that method's own
    /// doc comment). This is a *separate* lock from `instrument`/`with_
    /// clap_instrument_mut` above — see `clap_gui`'s own field doc
    /// comment for why: the audio thread never touches it, so a plain
    /// blocking `.lock()` here never actually contends with anything
    /// real, unlike locking `instrument` itself would while the audio
    /// thread's `try_lock()` on that one is mid-`process()`. Used by the
    /// wrapper window's native GUI embedding (`ui/effects_ui.rs`'s
    /// `InstrumentGuiAccess`), which can now call every `gui_*` method
    /// unconditionally, every frame, with no risk of silently skipping
    /// GUI upkeep on lock contention the way the old, `instrument`-
    /// sharing `try_with_clap_instrument_mut` sometimes did.
    pub fn with_clap_gui_mut<R>(
        &self,
        f: impl FnOnce(&mut crate::clap_host::ClapGuiState) -> R,
    ) -> Option<R> {
        let mut guard = self.clap_gui.lock_ignore_poison();
        Some(f(guard.as_mut()?))
    }

    /// See `gui_supported_cache`'s own field doc comment.
    pub fn gui_supported_cache(&self) -> &std::sync::OnceLock<bool> {
        &self.gui_supported_cache
    }

    /// `[main-thread]` — see `instrument::Instrument::refresh_latency_
    /// cache`'s own doc comment. `SlimphonyApp::refresh_latency_caches`
    /// calls this once per frame for every track. `try_lock`, not a
    /// blocking `.lock()` (this used to be one — see `try_with_clap_
    /// instrument_mut`'s own doc comment for the stutter that produced,
    /// compounded across every track at once here): a stale/skipped
    /// latency-cache refresh for one frame is inaudible and self-heals
    /// next frame, exactly the same staleness this codebase already
    /// accepts everywhere else a GUI-side value is rebuilt from a
    /// `try_lock`'d read.
    pub fn refresh_instrument_latency_cache(&self) {
        if let Ok(guard) = self.instrument.try_lock_ignore_poison() {
            if let Some(instrument) = guard.as_ref() {
                instrument.refresh_latency_cache();
            }
        }
    }

    /// Test-only direct access to render this track's instrument, without
    /// going through the real audio callback — lets a test exercise the
    /// exact instrument that `add_channel`/`load_wav_as_sampler` installed
    /// and confirm it actually produces audio, not just that its slot
    /// type matches.
    #[cfg(test)]
    pub fn render_for_test(
        &self,
        output: &mut [f32],
        out_channels: usize,
        sample_rate: u32,
        gain_l: f32,
        gain_r: f32,
    ) {
        if let Some(instrument) = self.instrument.lock_ignore_poison().as_mut() {
            self.drain_live_events(instrument.as_mut());
            let transport = crate::instrument::TransportInfo {
                tempo_bpm: 120.0,
                time_sig_num: 4,
                time_sig_den: 4,
                playing: false,
                song_pos_beats: 0.0,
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

/// Picks a well-known sample rate `[min_rate, max_rate]` actually
/// covers, preferring 48kHz. This reverses an earlier version of this
/// function's own "always pick the highest rate available" policy,
/// chosen specifically so a real high-rate interface would run at its
/// own native clock instead of being needlessly resampled on the way
/// out — a reasonable goal, but one that turned out not to hold on a
/// PipeWire/PulseAudio desktop (confirmed live, and the far more common
/// setup than a bare-ALSA/JACK one): the "default" device those layers
/// expose advertises an artificially wide range (seen in practice:
/// `1..384000Hz`) regardless of what their own shared graph actually
/// runs at internally (commonly 48kHz) — always maximizing against
/// that reported range doesn't avoid resampling at all, it just forces
/// the graph to either resample our stream continuously or repeatedly
/// renegotiate its own rate to match, which is exactly what was
/// causing frequent, otherwise-unexplained audio-callback stalls
/// (observed live, independent of whether the app was actually doing
/// anything — i.e. not a real CPU-load problem). 48kHz is also
/// PipeWire's own default native rate, so on that setup this is now
/// the *actual* no-resampling choice, not the highest number in the
/// reported range. Still a list of known rates, not the raw `max_rate`
/// outright, for the same reason as before (some devices/drivers
/// report a maximum no real hardware clock runs at); falls back to
/// `max_rate` itself only if the range doesn't contain any known rate
/// at all, and still climbs through the other well-known rates
/// (highest first) for an interface that genuinely doesn't support
/// 48kHz/44.1kHz at all. Extracted as its own pure function so this
/// policy is testable without a real `cpal::Device`.
fn pick_target_sample_rate(min_rate: u32, max_rate: u32) -> u32 {
    const PREFERRED_SAMPLE_RATES: [u32; 6] = [48_000, 44_100, 192_000, 176_400, 96_000, 88_200];
    PREFERRED_SAMPLE_RATES
        .into_iter()
        .find(|r| (min_rate..=max_rate).contains(r))
        .unwrap_or(max_rate)
}

/// The oversampling factor (see `oversampling`) a fresh engine starts
/// at, keyed off its own output sample rate — a lower base rate needs
/// more oversampling for the same absolute headroom above its own
/// Nyquist before the master's hard clip runs, so a lower `sample_rate`
/// gets a higher default factor:
///
/// | Sample Rate | Default oversampling |
/// |---|---|
/// | 192 kHz, 176.4 kHz, 96 kHz | 1x |
/// | 88.2 kHz | 2x |
/// | 48 kHz, 44.1 kHz, anything else | 4x |
///
/// 48kHz sits in the 4x bucket, not 2x, specifically because
/// `pick_target_sample_rate` now prefers it as the *default* rate on
/// most systems (see that function's own doc comment) — the same
/// absolute headroom above Nyquist a 192kHz/1x setup enjoys is worth
/// keeping at 48kHz too, now that it's the common case rather than the
/// fallback for a 44.1kHz-only device.
pub fn default_oversampling_factor(sample_rate: u32) -> u32 {
    match sample_rate {
        192_000 | 176_400 | 96_000 => 1,
        88_200 => 2,
        _ => 4,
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
    f32_configs
        .into_iter()
        .next()
        .ok_or_else(|| "output device has no f32 stream format".to_string())
}

/// Every well-known sample rate this app understands, in natural
/// high-to-low display order — what the Settings dialog's own Sample
/// Rate dropdown offers (filtered down to whatever `AudioEngine::
/// sample_rate_range` reports the current device actually supports),
/// independent of `pick_target_sample_rate`'s own different *preference*
/// order for which one to reach for automatically at startup.
pub const KNOWN_SAMPLE_RATES: [u32; 6] = [192_000, 176_400, 96_000, 88_200, 48_000, 44_100];

pub struct AudioEngine {
    _stream: cpal::Stream,
    pub sample_rate: u32,
    /// The device's own advertised `[min, max]` sample-rate range, as
    /// last queried (`new()`, and refreshed by `set_sample_rate`/
    /// `set_buffer_size` on every rebuild in case the default device
    /// changed) — lets the Settings dialog only ever offer a rate the
    /// device actually claims to support, same reasoning as
    /// `pick_target_sample_rate` not blindly trusting an inflated
    /// reported maximum (see that function's own doc comment).
    sample_rate_min: u32,
    sample_rate_max: u32,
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
    time_sig_den: Arc<AtomicU32>,
    /// Where the playback loop wraps back to 0, in beats — kept in sync
    /// with the GUI's own idea of "the song's length" every frame (see
    /// `set_loop_length_beats`), rather than the fixed `TIMELINE_BARS`
    /// span this used to always wrap at regardless of actual content.
    loop_length_beats_bits: Arc<AtomicU32>,
    /// The master hard clip's own oversampling factor (1/2/4/8 — see
    /// `oversampling`) — a plain integer, not float bits, since it's
    /// already one of those four exact values.
    oversampling_factor_bits: Arc<AtomicU32>,
    /// How much of the most recent audio block's own real-time budget
    /// actually got used, as a raw per-block percentage (0..100, though
    /// a block that overran its own deadline can read past 100) — the
    /// GUI applies its own peak-hold ballistics on top (see
    /// `ui/top_bar.rs`'s CPU meter), same as every other metering
    /// reading in this app.
    cpu_load_bits: Arc<AtomicU32>,
    master_volume_bits: Arc<AtomicU32>,
    master_pan_bits: Arc<AtomicU32>,
    /// The master bus's own peak level, in dBFS, from the most recent
    /// audio block — post-volume/pan/effects, after the final hard clip
    /// (see `mix_callback`'s own write site), so it can never itself
    /// read past 0dBFS. Read by the mixer's Master volume-knob VU meter.
    master_level_dbfs_bits: Arc<AtomicU32>,
    /// The master bus's own momentary LUFS/dB(A) readings, from the same
    /// block `master_level_dbfs_bits` was computed from — see
    /// `mix_callback`'s own write site. Read by the Master loudness
    /// chart (`ui/mixer.rs`), which cycles between these and
    /// `master_level_dbfs_bits` depending on which of its three states
    /// is showing.
    master_level_lufs_bits: Arc<AtomicU32>,
    master_level_dba_bits: Arc<AtomicU32>,
    tracks: Arc<Mutex<Vec<Arc<TrackHandle>>>>,
    /// The master bus's own insert-effect chain, run once on the fully
    /// summed mix, after every track's own chain has already run on its
    /// individual signal.
    pub master_effects: Arc<EffectChain>,
    /// Every track-bound automation track currently in the session —
    /// evaluated once per block, per entry, against the current playhead
    /// position (`mix_callback`'s own automation-evaluation pass), and
    /// written into whichever `parameters::ParameterId` each one targets.
    automation_tracks: Arc<Mutex<Vec<crate::automation::PlacedAutomationTrack>>>,
    /// Every clip-bound automation lane currently in the session
    /// (plans/D.Automation.md section 4.2) — evaluated once per block,
    /// per entry, and emitted as a MIDI CC/pitch-bend message into
    /// whichever track's own instrument it names, alongside that
    /// track's ordinary note scheduling. See
    /// `crate::automation::PlacedMidiAutomation`'s own doc comment for
    /// why this is a separate mechanism from `automation_tracks` rather
    /// than resolved through `parameters::ParameterId`.
    midi_automation: Arc<Mutex<Vec<crate::automation::PlacedMidiAutomation>>>,
    /// GUI-only copies of the last published automation lists — see
    /// `publish_if_changed`.
    automation_tracks_shadow: Mutex<Vec<crate::automation::PlacedAutomationTrack>>,
    midi_automation_shadow: Mutex<Vec<crate::automation::PlacedMidiAutomation>>,
    /// A pending `stop()`/`seek()` position, applied by the callback
    /// itself as the first thing it does each block — see `mix_callback`'s
    /// own comment at its read site for why this (not a direct GUI-thread
    /// store into `playhead_samples`) is what makes the callback that
    /// atomic's one and only writer.
    pending_seek: Arc<Mutex<Option<u64>>>,
    /// Incremented once per real callback invocation — the GUI's own
    /// watchdog (`SlimphonyApp::check_audio_watchdog`) polls this every
    /// frame and rebuilds the stream if it ever stops moving for more
    /// than a couple of seconds, regardless of what stalled it (an ALSA
    /// underrun cpal/the driver didn't cleanly recover from, observed in
    /// practice, or anything else) — the transport's own play/stop flag
    /// and playhead position are plain atomics with no way to tell on
    /// their own whether anything is still alive to act on them, so nothing
    /// upstream of this would otherwise ever notice a dead stream.
    heartbeat: Arc<AtomicU64>,
    /// Set by `mix_callback` whenever the playhead wraps due to looped
    /// playback — see that function's own doc comment at its write site
    /// for why the actual hard-reset-every-instrument response has to
    /// happen off the audio thread. Read (and cleared) via `take_loop_
    /// wrapped`, polled once per frame in `SlimphonyApp::update`.
    loop_wrapped: Arc<AtomicBool>,
    /// The Browser's Samples tab own "select it, hear it" preview voice
    /// — see `PreviewPlayer`.
    preview: Arc<PreviewPlayer>,
}

impl AudioEngine {
    pub fn new() -> Result<Self, String> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or("no default output device")?;
        let range = pick_output_config(&device)?;

        let (min_rate, max_rate) = (range.min_sample_rate().0, range.max_sample_rate().0);
        let target_rate = pick_target_sample_rate(min_rate, max_rate);
        // The device's own advertised rate range, not just what got
        // picked — on a PipeWire/PulseAudio system the "default" ALSA
        // device typically reports a wide range regardless of what the
        // shared graph actually runs at internally (commonly 48kHz),
        // so seeing e.g. "192000Hz (range 1..192000)" here is the clue
        // that the top of that range was taken at face value rather
        // than reflecting a rate the graph runs natively.
        eprintln!(
            "Audio device: {} — picked {target_rate}Hz (range {min_rate}..{max_rate})",
            device.name().unwrap_or_else(|_| "<unknown>".to_string())
        );

        let playing = Arc::new(AtomicBool::new(false));
        let playhead_samples = Arc::new(AtomicU64::new(0));
        let tempo_bpm_bits = Arc::new(AtomicU32::new(120f32.to_bits()));
        let time_sig_num = Arc::new(AtomicU32::new(4));
        let time_sig_den = Arc::new(AtomicU32::new(4));
        let loop_length_beats_bits = Arc::new(AtomicU32::new(total_beats(4).to_bits()));
        let oversampling_factor_bits =
            Arc::new(AtomicU32::new(default_oversampling_factor(target_rate)));
        let cpu_load_bits = Arc::new(AtomicU32::new(0f32.to_bits()));
        let master_volume_bits = Arc::new(AtomicU32::new(100f32.to_bits()));
        let master_pan_bits = Arc::new(AtomicU32::new(50f32.to_bits()));
        let master_level_dbfs_bits = Arc::new(AtomicU32::new(f32::NEG_INFINITY.to_bits()));
        let master_level_lufs_bits = Arc::new(AtomicU32::new(f32::NEG_INFINITY.to_bits()));
        let master_level_dba_bits = Arc::new(AtomicU32::new(f32::NEG_INFINITY.to_bits()));
        let tracks: Arc<Mutex<Vec<Arc<TrackHandle>>>> = Arc::new(Mutex::new(Vec::new()));
        let master_effects = Arc::new(EffectChain::new());
        let observed_buffer_frames = Arc::new(AtomicU32::new(0));
        let automation_tracks: Arc<Mutex<Vec<crate::automation::PlacedAutomationTrack>>> =
            Arc::new(Mutex::new(Vec::new()));
        let midi_automation: Arc<Mutex<Vec<crate::automation::PlacedMidiAutomation>>> =
            Arc::new(Mutex::new(Vec::new()));
        let pending_seek: Arc<Mutex<Option<u64>>> = Arc::new(Mutex::new(None));
        let heartbeat = Arc::new(AtomicU64::new(0));
        let loop_wrapped = Arc::new(AtomicBool::new(false));
        let preview = Arc::new(PreviewPlayer::new());

        // 512 frames is the default request (rather than the device's own
        // "Default", which on some drivers can be surprisingly large) —
        // low enough for responsive plugin GUIs/live playing, still safe
        // headroom above the smallest sizes that tend to crackle.
        let (stream, sample_rate) = build_stream(
            &device,
            &range,
            target_rate,
            Some(512),
            playing.clone(),
            playhead_samples.clone(),
            tempo_bpm_bits.clone(),
            time_sig_num.clone(),
            time_sig_den.clone(),
            loop_length_beats_bits.clone(),
            oversampling_factor_bits.clone(),
            cpu_load_bits.clone(),
            master_volume_bits.clone(),
            master_pan_bits.clone(),
            master_level_dbfs_bits.clone(),
            master_level_lufs_bits.clone(),
            master_level_dba_bits.clone(),
            tracks.clone(),
            master_effects.clone(),
            observed_buffer_frames.clone(),
            automation_tracks.clone(),
            midi_automation.clone(),
            heartbeat.clone(),
            pending_seek.clone(),
            loop_wrapped.clone(),
            preview.clone(),
        )?;

        Ok(Self {
            _stream: stream,
            sample_rate,
            sample_rate_min: min_rate,
            sample_rate_max: max_rate,
            buffer_size_frames: Some(512),
            observed_buffer_frames,
            playing,
            playhead_samples,
            tempo_bpm_bits,
            time_sig_num,
            time_sig_den,
            loop_length_beats_bits,
            oversampling_factor_bits,
            cpu_load_bits,
            master_volume_bits,
            master_pan_bits,
            master_level_dbfs_bits,
            master_level_lufs_bits,
            master_level_dba_bits,
            tracks,
            master_effects,
            automation_tracks,
            midi_automation,
            automation_tracks_shadow: Mutex::new(Vec::new()),
            midi_automation_shadow: Mutex::new(Vec::new()),
            pending_seek,
            heartbeat,
            loop_wrapped,
            preview,
        })
    }

    /// Starts playing `buffer` from the very beginning through the
    /// standalone preview voice — see `PreviewPlayer::play`.
    pub fn preview_play(&self, buffer: Arc<AudioBuffer>) {
        self.preview.play(buffer);
    }

    /// Whether the callback has wrapped the playhead due to looped
    /// playback since this was last checked — cleared as a side effect
    /// of reading it, so each real wrap is only ever reported once.
    /// Polled once per frame by `SlimphonyApp::update` — a wrap calls
    /// `stop_all_notes()` so nothing keeps ringing across the seam
    /// without forcing every instrument's DSP state back to startup the
    /// way a real Stop does (see `mix_callback`'s own `loop_wrapped` doc
    /// comment for why that can't happen on the audio thread itself).
    pub fn take_loop_wrapped(&self) -> bool {
        self.loop_wrapped.swap(false, Ordering::Relaxed)
    }

    /// Whether the callback is still actually running — a plain counter
    /// that only ever moves forward, so the caller just needs to notice
    /// it stopped changing. See this struct's own `heartbeat` field doc.
    pub fn heartbeat(&self) -> u64 {
        self.heartbeat.load(Ordering::Relaxed)
    }

    /// Replaces the full set of track-bound automation tracks — the only
    /// way any exist right now, since there's no automation-track UI yet
    /// (`add`/`remove`-single-entry methods can come once phase 4 of
    /// `plans/D.Automation.md` actually needs them).
    /// Called every GUI frame; see `publish_if_changed`.
    pub fn set_automation_tracks(&self, tracks: Vec<crate::automation::PlacedAutomationTrack>) {
        publish_if_changed(
            &self.automation_tracks_shadow,
            &self.automation_tracks,
            tracks,
            |a, b| a == b,
        );
    }

    /// Replaces the full set of clip-bound automation lanes — see
    /// `crate::automation::PlacedMidiAutomation`'s own doc comment.
    pub fn set_midi_automation(&self, lanes: Vec<crate::automation::PlacedMidiAutomation>) {
        publish_if_changed(
            &self.midi_automation_shadow,
            &self.midi_automation,
            lanes,
            |a, b| a == b,
        );
    }

    /// This device's own advertised `[min, max]` sample-rate range — see
    /// `sample_rate_min`/`sample_rate_max`'s own doc comment. Used by the
    /// Settings dialog to filter `KNOWN_SAMPLE_RATES` down to whatever
    /// this device actually claims to support.
    pub fn sample_rate_range(&self) -> (u32, u32) {
        (self.sample_rate_min, self.sample_rate_max)
    }

    /// Rebuilds the output stream at a different buffer size (frames per
    /// callback) — `None` for the device's own default. Every track,
    /// effect, and transport state is untouched (all shared via `Arc`
    /// already); only the cpal stream itself is torn down and recreated,
    /// so a channel that glitches under a plugin-heavy chain can be given
    /// more headroom without losing anything.
    pub fn set_buffer_size(&mut self, frames: Option<u32>) -> Result<(), String> {
        let rate = self.sample_rate;
        self.rebuild_stream(rate, frames)?;
        self.buffer_size_frames = frames;
        Ok(())
    }

    /// Rebuilds the output stream at a different sample rate — the
    /// Settings dialog's own Sample Rate dropdown, offering whatever of
    /// `KNOWN_SAMPLE_RATES` falls inside `sample_rate_range()`. Keeps
    /// the buffer size (and every other track/effect/transport state)
    /// untouched, same as `set_buffer_size` keeps the sample rate
    /// untouched. The master clip's own oversampling factor, unlike
    /// those, *is* re-picked here, via `default_oversampling_factor` —
    /// there's no longer a user-facing oversampling control for this to
    /// clobber (removed once it became clear it wasn't a setting worth
    /// exposing — it only ever bears on the master clip, not general
    /// "DAW audio quality"), so keeping the same *absolute* headroom
    /// above Nyquist that a fresh engine would pick for this rate is
    /// simply the correct behavior now, not a footgun.
    pub fn set_sample_rate(&mut self, rate: u32) -> Result<(), String> {
        let frames = self.buffer_size_frames;
        self.rebuild_stream(rate, frames)?;
        self.set_oversampling_factor(default_oversampling_factor(rate));
        Ok(())
    }

    /// The shared rebuild both `set_buffer_size` and `set_sample_rate`
    /// are thin wrappers over — re-queries the device (in case the
    /// system default changed since `new()`) and tears down/recreates
    /// just the `cpal::Stream`, leaving every `Arc`-shared track/effect/
    /// transport untouched.
    fn rebuild_stream(&mut self, rate: u32, frames: Option<u32>) -> Result<(), String> {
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
            self.playing.clone(),
            self.playhead_samples.clone(),
            self.tempo_bpm_bits.clone(),
            self.time_sig_num.clone(),
            self.time_sig_den.clone(),
            self.loop_length_beats_bits.clone(),
            self.oversampling_factor_bits.clone(),
            self.cpu_load_bits.clone(),
            self.master_volume_bits.clone(),
            self.master_pan_bits.clone(),
            self.master_level_dbfs_bits.clone(),
            self.master_level_lufs_bits.clone(),
            self.master_level_dba_bits.clone(),
            self.tracks.clone(),
            self.master_effects.clone(),
            self.observed_buffer_frames.clone(),
            self.automation_tracks.clone(),
            self.midi_automation.clone(),
            self.heartbeat.clone(),
            self.pending_seek.clone(),
            self.loop_wrapped.clone(),
            self.preview.clone(),
        )?;

        self._stream = stream;
        self.sample_rate = sample_rate;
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

    pub fn add_track(&self, id: u64) -> Arc<TrackHandle> {
        let handle = TrackHandle::new(id);
        self.tracks.lock_ignore_poison().push(handle.clone());
        handle
    }

    /// Removes a track from the mix entirely (used when a channel/track is
    /// deleted). Cheap and rare enough to just lock and retain.
    pub fn remove_track(&self, track: &Arc<TrackHandle>) {
        self.tracks
            .lock_ignore_poison()
            .retain(|t| !Arc::ptr_eq(t, track));
    }

    pub fn set_playing(&self, playing: bool) {
        self.playing.store(playing, Ordering::Relaxed);
    }

    pub fn is_playing(&self) -> bool {
        self.playing.load(Ordering::Relaxed)
    }

    pub fn stop(&self) {
        self.playing.store(false, Ordering::Relaxed);
        // Posted, not stored directly — see `pending_seek`'s own doc
        // comment for why a direct store here used to race the callback's
        // own advance-and-store and could leave the playhead wherever
        // whichever write happened to land last.
        *self.pending_seek.lock_ignore_poison() = Some(0);
        self.reset_all_instruments();
    }

    /// Hard-silences every track's instrument — release tails included —
    /// rather than just halting whatever's ringing. Each instrument is
    /// immediately ready for fresh input right after (a reset voice is
    /// just an idle one). Must only ever be called from the GUI/main
    /// thread — see `TrackHandle::reset_instrument`'s own doc comment
    /// for why (a blocking lock plus CLAP `note_off`, which is
    /// `[main-thread]`-only per the CLAP spec).
    ///
    /// Used by `stop()`, and by `SlimphonyApp`'s per-frame poll of
    /// `take_loop_wrapped` to give a looped playback wrap the same
    /// "everything stops cleanly" guarantee a manual Stop already has,
    /// without actually halting the transport.
    pub fn reset_all_instruments(&self) {
        {
            let tracks = self.tracks.lock_ignore_poison();
            for track in tracks.iter() {
                track.reset_instrument();
            }
        }
    }

    /// Sends note-offs for everything currently held, across every
    /// track's instrument, without the harder full-DSP-reset
    /// `reset_all_instruments` does — see `TrackHandle::stop_all_notes`'s
    /// own doc comment. Used by the loop-wrap case (`SlimphonyApp`'s
    /// per-frame `take_loop_wrapped` poll) instead of `reset_all_
    /// instruments`, so a seamless loop's own evolving/long-tailed
    /// instruments keep running rather than being forced back to their
    /// startup DSP state on every single pass.
    pub fn stop_all_notes(&self) {
        {
            let tracks = self.tracks.lock_ignore_poison();
            for track in tracks.iter() {
                track.stop_all_notes();
            }
        }
    }

    pub fn seek(&self, beats: f32) {
        let tempo = load_f32(&self.tempo_bpm_bits);
        let samples = (beats.max(0.0) / tempo * 60.0 * self.sample_rate as f32) as u64;
        *self.pending_seek.lock_ignore_poison() = Some(samples);
    }

    pub fn set_tempo(&self, bpm: f32) {
        store_f32(&self.tempo_bpm_bits, bpm);
    }

    pub fn set_time_sig_num(&self, n: u32) {
        self.time_sig_num.store(n, Ordering::Relaxed);
    }

    pub fn set_time_sig_den(&self, d: u32) {
        self.time_sig_den.store(d, Ordering::Relaxed);
    }

    /// Where the playback loop wraps back to 0 — pushed every frame
    /// from the GUI's own idea of the song's length (see
    /// `SlimphonyApp::song_length_bars`), so a song that's grown past
    /// the old fixed `TIMELINE_BARS` span loops at its own real end
    /// instead of being cut short.
    pub fn set_loop_length_beats(&self, beats: f32) {
        store_f32(&self.loop_length_beats_bits, beats.max(1.0));
    }

    /// The master hard clip's own oversampling factor — anything other
    /// than 1/2/4/8 is treated as 1 (a plain clip, no filtering) by
    /// `oversampling::ChannelOversampler`, so this doesn't need to
    /// validate `factor` itself.
    pub fn set_oversampling_factor(&self, factor: u32) {
        self.oversampling_factor_bits
            .store(factor, Ordering::Relaxed);
    }

    /// The most recent audio block's own raw CPU load reading (see
    /// `cpu_load_bits`'s own doc comment) — the GUI applies its own
    /// peak-hold on top of this each frame, same as every other
    /// metering reading.
    pub fn cpu_load_percent(&self) -> f32 {
        load_f32(&self.cpu_load_bits)
    }

    pub fn set_master_volume(&self, v: f32) {
        store_f32(&self.master_volume_bits, v);
    }

    pub fn set_master_pan(&self, v: f32) {
        store_f32(&self.master_pan_bits, v);
    }

    /// The master bus's own peak level, in dBFS, from the most recent
    /// audio block (post hard-clip, so never above 0dBFS) — see
    /// `master_level_dbfs_bits`'s own doc comment.
    pub fn master_level_dbfs(&self) -> f32 {
        load_f32(&self.master_level_dbfs_bits)
    }

    /// The master bus's own momentary LUFS reading, from the same block
    /// `master_level_dbfs` was computed from — see
    /// `master_level_lufs_bits`'s own doc comment.
    pub fn master_level_lufs(&self) -> f32 {
        load_f32(&self.master_level_lufs_bits)
    }

    /// The master bus's own A-weighted RMS ("dB(A)") reading, from the
    /// same block `master_level_dbfs` was computed from.
    pub fn master_level_dba(&self) -> f32 {
        load_f32(&self.master_level_dba_bits)
    }

    pub fn playhead_beats(&self) -> f32 {
        let samples = self.playhead_samples.load(Ordering::Relaxed) as f32;
        let tempo = load_f32(&self.tempo_bpm_bits);
        samples / self.sample_rate as f32 / 60.0 * tempo
    }
}

/// Raises the audio callback thread to real-time scheduling, run on its
/// *own* separate housekeeping thread rather than inline in the audio
/// callback — `tid_rx` delivers the callback thread's id exactly once,
/// the moment its first invocation captures it (cpal owns that thread
/// and never hands us a `JoinHandle` to configure ahead of time, so
/// this is the earliest point it's knowable at all). Doing the actual
/// escalation work here, off the audio thread, matters concretely: a
/// D-Bus round trip (below) has no bounded latency, and running it
/// inline on the very first callback risked stalling/glitching that
/// block waiting on it. A few dropped/late blocks while this resolves
/// in the background is the worst case instead.
///
/// Three tiers, each tried only if the last failed:
/// 1. `SCHED_FIFO` directly — works if this process already has
///    `CAP_SYS_NICE` or an `RLIMIT_RTPRIO` grant (root, or a
///    traditional `/etc/security/limits.d` "add this user to the
///    `audio` group" setup).
/// 2. RealtimeKit (`org.freedesktop.RealtimeKit1.MakeThreadRealtime`,
///    system D-Bus) — the standard *unprivileged* way desktop Linux
///    grants real-time scheduling: PipeWire, PulseAudio, and JACK all
///    go through this exact service instead of asking for a group
///    membership. It runs as a system-activated daemon on effectively
///    every modern desktop and authorizes the request itself (via
///    logind/polkit, gated on this being an active graphical session),
///    no special group needed.
/// 3. RealtimeKit's own nice-priority grant
///    (`MakeThreadHighPriority`) — less capable than real-time
///    scheduling, but still a genuine improvement, and typically
///    authorized even more readily than tier 2.
///
/// If all three fail (no D-Bus session at all, say — a bare TTY or a
/// minimal container), this gives up silently. Normal `SCHED_OTHER`
/// scheduling is a perfectly fine fallback, not a broken state worth
/// warning about on every ordinary launch.
///
/// An earlier version of this function also called `mlockall(MCL_CURRENT
/// | MCL_FUTURE)` up front, to protect against page-fault-induced audio
/// jitter. That's process-wide, not per-thread — it forces *every*
/// future memory mapping in the whole process to be pinned into RAM, not
/// just the audio thread's own. That includes whatever Mesa's GPU driver
/// maps to upload a compiled shader for a plugin's own GPU-accelerated
/// GUI (Vital's JUCE/OpenGL editor, in particular) — pinning those
/// mappings breaks the driver's own memory manager, observed here as a
/// hard crash opening Vital's GUI (`radeonsi: ... LLVM failed to upload
/// shader` immediately followed by a segfault). Removed rather than
/// scoped down: there's no reliable way from here to lock only the
/// audio thread's own pages while leaving a plugin's GPU allocations
/// (made on entirely different threads, at unpredictable times as its
/// GUI opens/resizes/redraws) alone.
#[cfg(target_os = "linux")]
fn raise_audio_thread_priority_async(tid_rx: std::sync::mpsc::Receiver<i32>) {
    std::thread::spawn(move || {
        let Ok(tid) = tid_rx.recv() else { return };
        raise_thread_priority_sync(tid, "Audio thread");
    });
}

#[cfg(not(target_os = "linux"))]
fn raise_audio_thread_priority_async(_tid_rx: std::sync::mpsc::Receiver<i32>) {}

/// The actual three-tier escalation logic, factored out of
/// `raise_audio_thread_priority_async` so `thread_pool::ThreadPool::new`
/// can apply the exact same mechanism to its own `clap-thread-pool-N`
/// worker threads — those threads would otherwise sit at plain
/// `SCHED_OTHER` priority while the real-time audio thread blocks
/// waiting on them (`ThreadPool::execute`'s `cv.wait_while`), a textbook
/// priority-inversion setup. Unlike the audio callback thread (whose own
/// first invocation must not stall on a D-Bus round trip — see the
/// caller above), a worker thread has no deadline until its first task
/// arrives, so it's fine to call this synchronously right at the top of
/// the thread, before `worker_loop` starts waiting for work. `label` is
/// just for the log line (which thread this was, since several threads
/// now call this).
#[cfg(target_os = "linux")]
pub(crate) fn raise_thread_priority_sync(tid: i32, label: &str) {
    let param = libc::sched_param { sched_priority: 80 };
    let sched_fifo_ok =
        unsafe { libc::sched_setscheduler(tid as libc::pid_t, libc::SCHED_FIFO, &param) == 0 };
    if sched_fifo_ok {
        eprintln!("{label}: running at SCHED_FIFO real-time priority 80");
        return;
    }

    let Ok(conn) = zbus::blocking::Connection::system() else {
        return;
    };
    let pid = std::process::id() as u64;
    // RealtimeKit's own real-time priority range is typically
    // capped well below the kernel's own 1..99 (a conservative
    // desktop policy default, usually single digits to ~20) — 10
    // sits comfortably inside that for practically any
    // configuration without needing to first query
    // `Get(MaxRealtimePriority)` just to pick a number.
    const RTKIT_PRIORITY: u32 = 10;
    let realtime = conn.call_method(
        Some("org.freedesktop.RealtimeKit1"),
        "/org/freedesktop/RealtimeKit1",
        Some("org.freedesktop.RealtimeKit1"),
        "MakeThreadRealtime",
        &(pid, tid as u64, RTKIT_PRIORITY),
    );
    if realtime.is_ok() {
        eprintln!("{label}: running at real-time priority {RTKIT_PRIORITY} (via RealtimeKit)");
        return;
    }

    const RTKIT_NICE: i32 = -10;
    let high_priority = conn.call_method(
        Some("org.freedesktop.RealtimeKit1"),
        "/org/freedesktop/RealtimeKit1",
        Some("org.freedesktop.RealtimeKit1"),
        "MakeThreadHighPriority",
        &(pid, tid as u64, RTKIT_NICE),
    );
    if high_priority.is_ok() {
        eprintln!("{label}: raised to niceness {RTKIT_NICE} (via RealtimeKit)");
    }
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn raise_thread_priority_sync(_tid: i32, _label: &str) {}

/// Puts the calling thread's FPU into flush-to-zero / denormals-are-zero
/// mode. Denormal (subnormal) floats are handled in microcode, tens of
/// times slower than normal ones, and a decaying filter/reverb tail
/// reaches them naturally once input stops — the classic "CPU spikes
/// after Stop" glitch. The bundled DSP crates flush their own state, but
/// third-party plugins and the C TriadicSynth don't necessarily; setting
/// the mode on the audio thread (and every thread-pool worker) covers
/// everything, the same way JUCE's `ScopedNoDenormals` and most hosts do.
/// A no-op on architectures without the flag.
pub(crate) fn enable_flush_denormals() {
    #[cfg(target_arch = "x86_64")]
    unsafe {
        // MXCSR bit 15 = FTZ, bit 6 = DAZ.
        let mut csr: u32 = 0;
        std::arch::asm!("stmxcsr [{0}]", in(reg) &mut csr, options(nostack, preserves_flags));
        csr |= 0x8040;
        std::arch::asm!("ldmxcsr [{0}]", in(reg) &csr, options(nostack, preserves_flags));
    }
    #[cfg(target_arch = "aarch64")]
    unsafe {
        // FPCR bit 24 = FZ (flush-to-zero, covers both directions).
        let mut fpcr: u64;
        std::arch::asm!("mrs {0}, fpcr", out(reg) fpcr, options(nomem, nostack, preserves_flags));
        fpcr |= 1 << 24;
        std::arch::asm!("msr fpcr, {0}", in(reg) fpcr, options(nomem, nostack, preserves_flags));
    }
}

/// The calling thread's own OS thread id — a plain `i32` (not
/// `libc::pid_t`) specifically so this stays callable from
/// unconditional, cross-platform code (`build_stream` below): `libc`
/// itself is a Linux-only dependency (see Cargo.toml), so nothing
/// outside a `#[cfg(target_os = "linux")]`-gated function body may
/// name any of its types directly.
#[cfg(target_os = "linux")]
pub(crate) fn current_thread_id() -> i32 {
    unsafe { libc::syscall(libc::SYS_gettid) as i32 }
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn current_thread_id() -> i32 {
    0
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
    time_sig_den: Arc<AtomicU32>,
    loop_length_beats_bits: Arc<AtomicU32>,
    oversampling_factor_bits: Arc<AtomicU32>,
    cpu_load_bits: Arc<AtomicU32>,
    master_volume_bits: Arc<AtomicU32>,
    master_pan_bits: Arc<AtomicU32>,
    master_level_dbfs_bits: Arc<AtomicU32>,
    master_level_lufs_bits: Arc<AtomicU32>,
    master_level_dba_bits: Arc<AtomicU32>,
    tracks: Arc<Mutex<Vec<Arc<TrackHandle>>>>,
    master_effects: Arc<EffectChain>,
    observed_buffer_frames: Arc<AtomicU32>,
    automation_tracks: Arc<Mutex<Vec<crate::automation::PlacedAutomationTrack>>>,
    midi_automation: Arc<Mutex<Vec<crate::automation::PlacedMidiAutomation>>>,
    heartbeat: Arc<AtomicU64>,
    pending_seek: Arc<Mutex<Option<u64>>>,
    loop_wrapped: Arc<AtomicBool>,
    preview: Arc<PreviewPlayer>,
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

    let mut track_scratch: Vec<f32> = Vec::new();
    let mut sidechain_scratch: Vec<f32> = Vec::new();
    let mut routing_scratch = RoutingScratch::new();
    // One weighting-filter instance per output channel, not one shared
    // across the whole interleaved stream — an IIR filter has memory, so
    // running it straight over interleaved L/R/L/R samples would corrupt
    // each channel's own filtered signal with the other channel's
    // history. Built once here (not per-callback) since each carries a
    // real filter state that must persist frame to frame.
    let mut master_a_weighting: Vec<crate::metering::AWeighting> = (0..out_channels)
        .map(|_| crate::metering::AWeighting::new(sample_rate as f32))
        .collect();
    let mut master_k_weighting: Vec<crate::metering::KWeighting> = (0..out_channels)
        .map(|_| crate::metering::KWeighting::new(sample_rate as f32))
        .collect();
    // One oversampled-clip state per output channel — see
    // `oversampling`'s own module doc. `effects::MAX_BLOCK_FRAMES` is
    // this app's own established "largest block we ever expect" bound
    // (already used for CLAP/LADSPA block-size negotiation), comfortably
    // covering every entry in `BUFFER_SIZE_OPTIONS` with room to spare.
    let mut oversamplers: Vec<crate::oversampling::ChannelOversampler> = (0..out_channels)
        .map(|_| crate::oversampling::ChannelOversampler::new(crate::effects::MAX_BLOCK_FRAMES))
        .collect();
    let mut priority_tid_sent = false;
    // The housekeeping thread does the actual (potentially slow, D-Bus-
    // involving) escalation work — see `raise_audio_thread_priority_
    // async`'s own doc comment for why that can't happen inline here.
    // This callback's own first-invocation cost is just one syscall
    // (`current_thread_id`) plus a channel send, not the escalation
    // itself.
    let (tid_tx, tid_rx) = std::sync::mpsc::channel::<i32>();
    raise_audio_thread_priority_async(tid_rx);

    let stream = device
        .build_output_stream(
            &config,
            move |output: &mut [f32], _info: &cpal::OutputCallbackInfo| {
                if !priority_tid_sent {
                    let _ = tid_tx.send(current_thread_id());
                    priority_tid_sent = true;
                    enable_flush_denormals();
                }
                observed_buffer_frames.store(
                    (output.len() / out_channels.max(1)) as u32,
                    Ordering::Relaxed,
                );
                // A plain counter, not a timestamp — the GUI thread (see
                // `SlimphonyApp::check_audio_watchdog`) only cares whether
                // this is still moving at all, and a wrapping add can
                // never itself be the reason a callback stalls, unlike
                // e.g. reading the system clock from a real-time thread.
                heartbeat.fetch_add(1, Ordering::Relaxed);
                // A panic anywhere inside `mix_callback` — this block's
                // own bug or one yet to be found — would otherwise unwind
                // straight out of cpal's driving loop and permanently
                // kill this thread: the transport controls (play/stop
                // icon, draggable playhead) are pure GUI-thread state, so
                // they'd keep working forever while audio silently never
                // plays again, with nothing in the UI to show why.
                // `catch_unwind` turns that into one silent block instead
                // — the stream, and the next callback, survive.
                let mixed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    mix_callback(
                        output,
                        out_channels,
                        sample_rate,
                        &playing,
                        &playhead_samples,
                        &tempo_bpm_bits,
                        &time_sig_num,
                        &time_sig_den,
                        &loop_length_beats_bits,
                        &oversampling_factor_bits,
                        &master_volume_bits,
                        &master_pan_bits,
                        &master_level_dbfs_bits,
                        &master_level_lufs_bits,
                        &master_level_dba_bits,
                        &tracks,
                        &master_effects,
                        &mut track_scratch,
                        &mut sidechain_scratch,
                        &mut routing_scratch,
                        &mut master_a_weighting,
                        &mut master_k_weighting,
                        &mut oversamplers,
                        &cpu_load_bits,
                        &automation_tracks,
                        &midi_automation,
                        &pending_seek,
                        &loop_wrapped,
                        &preview,
                    );
                }));
                if mixed.is_err() {
                    output.fill(0.0);
                    eprintln!("audio callback panicked; this block is silent, stream stays alive");
                }
            },
            |err| eprintln!("audio stream error: {err}"),
            None,
        )
        .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    Ok((stream, sample_rate))
}

/// Plugin-delay-compensation's own pure arithmetic, pulled out of
/// `mix_callback` so it has a direct unit test instead of only an
/// indirect, harder-to-pin-down full-mix one — same "extract pure
/// arithmetic, test it directly" call `ui/delay_ui.rs::row_two_widths`
/// already made for an unrelated layout calculation, per `plans/
/// J.StyleGuideAndTips.md` section 8.
///
/// `own_latency[i]`: track `i`'s own instrument + effect chain latency,
/// in isolation. `order`: a topological order over the routing graph
/// (any track processed only after everything routed into it already
/// has been — same order the real per-track mixing loop uses).
/// `out_edges[i]`: which track indices track `i` itself feeds.
///
/// Returns `compensation`, where `compensation[i]` is how many samples
/// track `i`'s own *final* output should be delayed by so every path
/// into master — direct, or via one or more routed hops — ends up
/// carrying the exact same total latency. Computed by propagating each
/// track's own cumulative ("effective") latency forward along `out_
/// edges` in topological order (exactly how `received_input` audio
/// itself already gets accumulated in the real mixing loop), then
/// subtracting every track's own effective latency from the global
/// maximum.
///
/// `#[cfg(test)]`-only: `mix_callback`'s own real, per-block caller
/// uses `compute_latency_compensation_into` directly (allocation-free
/// — see its own doc comment), so this allocating wrapper only still
/// exists for `latency_compensation_tests`' own simple `Vec`-in/
/// `Vec`-out calls.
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

/// Same computation as `compute_latency_compensation` above (kept as a
/// thin, allocating wrapper around this specifically so its own direct
/// unit tests below stay simple plain-`Vec`-in, plain-`Vec`-out calls),
/// writing into caller-owned `incoming_max_latency`/`effective_latency`/
/// `compensation` (each already sized to `own_latency.len()` — see
/// `RoutingScratch::ensure_len`) instead of allocating three fresh
/// `Vec`s every call — `mix_callback`'s own real, per-block caller.
/// `incoming_max_latency`/`effective_latency` must already be
/// zero-filled by the caller (`ensure_len` does this); `compensation`
/// doesn't need pre-filling since every index is written here.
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
        // Three tracks, none routed to each other (an empty `out_edges`
        // for all three — "direct to master" isn't itself represented
        // in this function's own inputs, matching that master isn't a
        // `TrackHandle` in the mix graph either): latencies 0, 200, 500.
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
        // Track 0 (100 samples latency) feeds track 1 (50 samples of its
        // own) which feeds master; track 2 (own 80 samples) goes
        // straight to master. Track 1's own *effective* latency is
        // 100+50=150 (it inherits track 0's own latency on top of its
        // own), which should end up the global max here.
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

/// Reused, per-block-allocation-free scratch for `mix_callback`'s own
/// automation-write accumulator and its routing-graph + latency-
/// compensation pre-pass — every `Vec` here is sized by track count
/// (which only changes when a track is added/removed, not every
/// block) and cleared-in-place (`.clear()`/`.truncate()`/`.resize()`,
/// never a fresh `Vec::new()`) rather than reallocated fresh each
/// callback. Same "own it once outside the callback, reuse every
/// block" pattern `track_scratch`/`sidechain_scratch` already
/// establish elsewhere in this file — this used to be a dozen-odd
/// `Vec::new()`/`Vec::with_capacity()`/`.clone()`/`.collect()` calls
/// inline in `mix_callback` every single block, on the reasoning that
/// they were each individually small; per `plans/
/// U.ThreadingAudioFindings.md` finding 1, size doesn't bound the
/// actual hazard (a contended allocator lock can stall the audio
/// thread regardless of how small this particular request is), so
/// this follows the same fix already applied to `sidechain_scratch`
/// for exactly that reason.
struct RoutingScratch {
    /// This block's per-parameter automation sum, before it's applied
    /// — see the track-bound-automation section of `mix_callback`.
    automation_writes: Vec<(crate::parameters::ParameterId, f32)>,
    /// `out_edges[i]`/`out_gains[i]`: which tracks `i` itself routes
    /// into, and at what gain.
    out_edges: Vec<Vec<usize>>,
    out_gains: Vec<Vec<f32>>,
    direct_to_master: Vec<bool>,
    direct_to_master_gain: Vec<f32>,
    /// Ordering-only edges from a sidechain source to its consumer —
    /// see `mix_callback`'s own doc comment on why these must never
    /// join `out_edges`/`out_gains` themselves.
    sidechain_order_edges: Vec<Vec<usize>>,
    /// `out_edges` merged with `sidechain_order_edges`, purely for the
    /// topological sort below — copied field-by-field from `out_edges`
    /// each block (`Vec::clear`+`extend_from_slice` into already-
    /// allocated inner `Vec`s), never `out_edges.clone()`.
    combined_edges: Vec<Vec<usize>>,
    in_degree: Vec<u32>,
    queue: std::collections::VecDeque<usize>,
    processed: Vec<bool>,
    order: Vec<usize>,
    own_latency: Vec<u32>,
    /// `compute_latency_compensation_into`'s own working buffers — see
    /// that function's doc comment.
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
}

impl RoutingScratch {
    fn new() -> Self {
        Self {
            automation_writes: Vec::new(),
            out_edges: Vec::new(),
            out_gains: Vec::new(),
            direct_to_master: Vec::new(),
            direct_to_master_gain: Vec::new(),
            sidechain_order_edges: Vec::new(),
            combined_edges: Vec::new(),
            in_degree: Vec::new(),
            queue: std::collections::VecDeque::new(),
            processed: Vec::new(),
            order: Vec::new(),
            own_latency: Vec::new(),
            incoming_max_latency: Vec::new(),
            effective_latency: Vec::new(),
            compensation: Vec::new(),
            note_offs: Vec::new(),
            note_ons: Vec::new(),
            master_gain_curve: Vec::new(),
            last_master_gain: f32::NAN,
            last_master_pan_l: f32::NAN,
            last_master_pan_r: f32::NAN,
        }
    }

    /// Grows/shrinks every field to exactly `n` tracks — a no-op past
    /// the first call for as long as the track count stays the same,
    /// which is every block except the rare one where a track was
    /// just added or removed. `resize_with`/`truncate` on the `Vec<
    /// Vec<_>>` fields preserve whichever inner `Vec`s survive (so
    /// their own already-grown capacity isn't lost just because the
    /// track count briefly changed); `.clear()`ing every surviving
    /// inner `Vec` here (rather than at each per-block use site) keeps
    /// every call site below a plain `push`/`extend`.
    ///
    /// `direct_to_master`/`direct_to_master_gain`/`own_latency` are
    /// fully overwritten by index for every `0..n` in the per-track
    /// loops below, so `resize` alone (no fill) is enough for those —
    /// but `in_degree`/`processed`/`incoming_max_latency`/
    /// `effective_latency` are *accumulated into* (`+=`/`.max(...)`)
    /// or read before every index is necessarily written this block,
    /// so those four need an explicit zero/false fill every call, not
    /// just on the rare size change `resize` alone would catch.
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

/// GUI-side publish of a freshly built list into an audio-shared mutex,
/// skipped entirely when it equals the last published copy (`shadow`,
/// a GUI-only mutex). The GUI rebuilds these lists every frame; without
/// this it took the audio-shared lock 60 times a second per list, and
/// every collision made the callback skip that data for a block. On a
/// real change the swap is a pointer exchange and the old list is
/// dropped only after the lock is released.
fn publish_if_changed<T: Clone>(
    shadow: &Mutex<Vec<T>>,
    shared: &Mutex<Vec<T>>,
    mut fresh: Vec<T>,
    same: impl Fn(&Vec<T>, &Vec<T>) -> bool,
) {
    let mut shadow = shadow.lock_ignore_poison();
    if same(&shadow, &fresh) {
        return;
    }
    *shadow = fresh.clone();
    {
        let mut guard = shared.lock_ignore_poison();
        std::mem::swap(&mut *guard, &mut fresh);
    }
    drop(fresh);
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

/// Beats to an absolute sample index, in `f64`: `f32` loses sample
/// precision past 2^24 samples (about six minutes at 48kHz), which
/// would silently undo sample-accurate scheduling on a long song.
/// Truncates, matching the block-boundary comparisons around it.
fn beats_to_sample(beats: f64, tempo_bpm: f64, sample_rate: f64) -> i64 {
    (beats / tempo_bpm * 60.0 * sample_rate) as i64
}

/// Where an absolute sample index lands inside the current block, for
/// `Instrument::note_on_at`/`note_off_at` — an overdue event (a note-off
/// whose deadline a tempo change moved behind this block) lands on
/// frame 0, one past the end on the last frame.
fn block_offset(sample: i64, block_start: i64, frame_count: usize) -> u32 {
    (sample - block_start).clamp(0, frame_count as i64 - 1) as u32
}

/// Queues an onset for `mix_callback`'s deferred note emission and
/// books its note-off deadline. If an earlier note on the same pitch is
/// still sounding, its own note-off is queued first, no later than this
/// onset's offset, so the plugin sees off-then-on rather than a stale
/// note-off cutting the new note short.
#[allow(clippy::too_many_arguments)]
fn queue_onset(
    track: &TrackHandle,
    note_offs: &mut Vec<(u8, u32)>,
    note_ons: &mut Vec<(u8, u8, u32)>,
    pitch: u8,
    velocity: u8,
    offset: u32,
    end_sample: i64,
    block_start: i64,
    frame_count: usize,
) {
    let prior_due = track.scheduled_note_off_sample(pitch);
    if prior_due < i64::MAX {
        note_offs.push((
            pitch,
            block_offset(prior_due, block_start, frame_count).min(offset),
        ));
    }
    track.mark_note_on(pitch);
    track.schedule_note_off(pitch, end_sample);
    note_ons.push((pitch, velocity, offset));
}

/// Grows/shrinks a `Vec` of `Vec`s to exactly `n` outer entries,
/// clearing (not dropping/reallocating) every surviving inner `Vec` —
/// the one helper `RoutingScratch::ensure_len` uses for each of its
/// `Vec<Vec<_>>` fields, generic over the inner element type since
/// `out_edges`/`sidechain_order_edges`/`combined_edges` (`usize`) and
/// `out_gains` (`f32`) are otherwise identical shapes.
fn resize_vov<T>(v: &mut Vec<Vec<T>>, n: usize) {
    if v.len() < n {
        v.resize_with(n, Vec::new);
    } else {
        v.truncate(n);
    }
    for inner in v.iter_mut() {
        inner.clear();
    }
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
    time_sig_den: &AtomicU32,
    loop_length_beats_bits: &AtomicU32,
    oversampling_factor_bits: &AtomicU32,
    master_volume_bits: &AtomicU32,
    master_pan_bits: &AtomicU32,
    master_level_dbfs_bits: &AtomicU32,
    master_level_lufs_bits: &AtomicU32,
    master_level_dba_bits: &AtomicU32,
    tracks: &Mutex<Vec<Arc<TrackHandle>>>,
    master_effects: &EffectChain,
    track_scratch: &mut Vec<f32>,
    // Reused scratch for `EffectChain::process`'s own sidechain lookup
    // (`plans/P.Sidechain.md`) — resized in place, never a fresh `Vec`
    // per call, same "owned once outside the callback, reused every
    // block" pattern `track_scratch` itself already establishes. See
    // the `sidechain_lookup` closure's own doc comment below for why
    // this exists.
    sidechain_scratch: &mut Vec<f32>,
    // Reused scratch for this callback's own routing-graph/latency-
    // compensation pre-pass — see `RoutingScratch`'s own doc comment.
    routing_scratch: &mut RoutingScratch,
    master_a_weighting: &mut [crate::metering::AWeighting],
    master_k_weighting: &mut [crate::metering::KWeighting],
    oversamplers: &mut [crate::oversampling::ChannelOversampler],
    cpu_load_bits: &AtomicU32,
    automation_tracks: &Mutex<Vec<crate::automation::PlacedAutomationTrack>>,
    midi_automation: &Mutex<Vec<crate::automation::PlacedMidiAutomation>>,
    pending_seek: &Mutex<Option<u64>>,
    loop_wrapped: &AtomicBool,
    preview: &PreviewPlayer,
) {
    // How much of this block's own real-time budget (its wall-clock
    // duration at `sample_rate`) actually got used — the DAW-relevant
    // sense of "CPU load": not overall system usage, but how close this
    // callback is to missing its own deadline (the only thing that
    // actually causes an audible glitch). Measured across the *whole*
    // function, including the early-return below, so a degenerate
    // `out_channels == 0` block still reports something rather than
    // leaving the last real reading stale forever.
    let block_start = std::time::Instant::now();
    let report_load = |frame_count: usize| {
        let budget_secs = frame_count as f64 / sample_rate.max(1) as f64;
        let used_secs = block_start.elapsed().as_secs_f64();
        let load_percent = if budget_secs > 0.0 {
            (used_secs / budget_secs * 100.0) as f32
        } else {
            0.0
        };
        store_f32(cpu_load_bits, load_percent);
    };

    output.fill(0.0);
    if out_channels == 0 {
        report_load(0);
        return;
    }
    // Mixed in early, before any per-track content, so it flows through
    // the same master effects/pan/hard-clip pipeline everything else
    // does (protected from an ear-damaging spike the same way) rather
    // than needing its own separate output path.
    preview.process_into(output, out_channels);

    let frame_count = output.len() / out_channels;
    // `playhead_samples` has exactly one writer: this callback. A
    // GUI-thread `stop()`/`seek()` no longer stores into it directly —
    // it posts a request here instead, applied first thing, before this
    // block's own read — so there's no way for a jump to 0 (Stop) and
    // this block's own "advance by one more block" write to race each
    // other and leave the position wherever whichever one happened to
    // land last (previously observed live: Stop would flip the cursor to
    // 0 for a moment and then snap back to roughly where it was, since
    // an already-in-flight callback that had captured `is_playing` as
    // still true a moment earlier would finish out its own advance-and-
    // store after `stop()`'s own zero-store already landed).
    if let Ok(mut pending) = pending_seek.try_lock_ignore_poison() {
        if let Some(target) = pending.take() {
            playhead_samples.store(target, Ordering::Relaxed);
        }
    }
    let is_playing = playing.load(Ordering::Relaxed);
    let base_sample = playhead_samples.load(Ordering::Relaxed);
    let tempo = load_f32(tempo_bpm_bits).max(1.0);
    let master = load_f32(master_volume_bits) / 100.0;
    let sr64 = sample_rate as f64;
    let tempo64 = tempo as f64;
    let song_pos_beats = base_sample as f64 / sr64 / 60.0 * tempo64;
    let transport = crate::instrument::TransportInfo {
        tempo_bpm: tempo,
        time_sig_num: time_sig_num.load(Ordering::Relaxed),
        time_sig_den: time_sig_den.load(Ordering::Relaxed),
        playing: is_playing,
        song_pos_beats,
    };

    if track_scratch.len() != output.len() {
        track_scratch.resize(output.len(), 0.0);
    }

    if let Ok(tracks) = tracks.try_lock_ignore_poison() {
        // Track-bound automation (`automation::PlacedAutomationTrack`,
        // `plans/D.Automation.md` section 2): evaluated fresh every
        // block, only while actually playing (a stopped transport isn't
        // "at" any particular position worth automating toward, and
        // this keeps automation from fighting a manual knob edit made
        // while stopped) — before any of this block's own mixing below,
        // so the mix reflects whatever automation just wrote. Several
        // automation tracks can target the same parameter at once: per
        // section 2, that's `sum`, not last-write-wins, then hard-
        // clamped into `0..100%` (an automation clip's own value is
        // always a plain percentage — see `automation.rs`'s own doc
        // comment on why it isn't stored in the target's native range)
        // — the same way an audio signal hard-clips past its headroom,
        // not silently rescaled — evaluated in stable (track-list)
        // order so the result is deterministic, then scaled into
        // whichever native range this specific target actually needs.
        // `try_lock` (never blocks the audio thread) the same way every
        // other cross-thread state here is read; a GUI-side edit to the
        // automation list mid-block just waits for the next one.
        if let Ok(automation_tracks) = automation_tracks.try_lock_ignore_poison() {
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
                for &(target, value_percent) in routing_scratch.automation_writes.iter() {
                    let value_percent = value_percent.clamp(0.0, 100.0);
                    // `ParameterId` has exactly one variant — every
                    // automatable value in the session, DAW-native or
                    // hosted-plugin, is addressed as `PluginParam(owner,
                    // index)` (`plans/Y.DawNativeControlsAsClapPlugins.md`)
                    // — so this is an irrefutable destructure, not a
                    // `match`. `EffectControl::apply_automated_percent`/
                    // `ParamCell::apply_automated_percent` both already
                    // check the "is a manual edit in progress" gate
                    // (`EffectControl::user_controlled`) before writing,
                    // so every arm below just needs to find the right
                    // cell and hand it the raw percent.
                    let crate::parameters::ParameterId::PluginParam(owner, index) = target;
                    match owner {
                        // This track's own built-in Volume (index 0) or
                        // Pan (index 1) knob — see `ParameterOwner::
                        // TrackStrip`'s own doc comment for why that
                        // mapping is fixed.
                        crate::parameters::ParameterOwner::TrackStrip(track_id) => {
                            if let Some(handle) = tracks.iter().find(|t| t.id() == track_id) {
                                match index {
                                    0 => {
                                        handle.volume_control.apply_automated_percent(value_percent)
                                    }
                                    1 => handle.pan_control.apply_automated_percent(value_percent),
                                    _ => {}
                                }
                            }
                        }
                        // A track's own *instrument* slot sits behind
                        // `dyn Instrument`'s type erasure — reached
                        // via `param_cells()`, not a plain
                        // `&EffectControl`, since the audio thread
                        // never sees the concrete `ClapInstrument`/
                        // `Vst3Instrument` type. `try_lock`, never
                        // blocks, same as every other cross-thread
                        // read/write here — a GUI-thread edit mid-
                        // block (loading a new instrument onto this
                        // slot) just means this automation write
                        // waits for the next block.
                        crate::parameters::ParameterOwner::Instrument(track_id) => {
                            if let Some(handle) = tracks.iter().find(|t| t.id() == track_id) {
                                if let Ok(guard) = handle.instrument.try_lock_ignore_poison() {
                                    if let Some(cell) = guard
                                        .as_ref()
                                        .and_then(|inst| inst.param_cells().get(index))
                                    {
                                        cell.apply_automated_percent(value_percent);
                                    }
                                }
                            }
                        }
                        // One of a track's own insert-effect-chain
                        // slots — reached directly, the same way
                        // `EffectChain::process` itself already
                        // walks `handle.effects.slots` further below
                        // in this same function.
                        crate::parameters::ParameterOwner::TrackEffect(track_id, slot_id) => {
                            if let Some(handle) = tracks.iter().find(|t| t.id() == track_id) {
                                if let Ok(slots) = handle.effects.slots.try_lock_ignore_poison() {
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
                        // One of Master's own insert-effect-chain
                        // slots.
                        crate::parameters::ParameterOwner::MasterEffect(slot_id) => {
                            if let Ok(slots) = master_effects.slots.try_lock_ignore_poison() {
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

        // Clip-bound automation (`automation::PlacedMidiAutomation`,
        // `plans/D.Automation.md` section 4.2): same per-block
        // evaluate-while-playing shape as track-bound automation just
        // above, but resolved straight to a MIDI CC/pitch-bend message
        // on the named track's own instrument instead of a
        // `ParameterId` write — ordinary MIDI data riding alongside
        // that same instrument's note scheduling below, per that
        // section's own spec, never through the `ParameterId`/
        // `Parameter` machinery at all. A percentage of `0..100` maps
        // to a CC value of `0..127` directly; pitch bend instead centers
        // `50%` on the 14-bit range's own center (`8192`) so a freshly
        // created, still-flat automation clip (default value `0%`)
        // doesn't yank pitch down to its floor before the user has
        // drawn anything.
        if let Ok(midi_automation) = midi_automation.try_lock_ignore_poison() {
            if is_playing {
                for entry in midi_automation.iter() {
                    let Some(value_percent) =
                        crate::automation::evaluate_track(&entry.track, song_pos_beats as f32)
                    else {
                        continue;
                    };
                    let value_percent = value_percent.clamp(0.0, 100.0);
                    let Some(handle) = tracks.iter().find(|t| t.id() == entry.track_id) else {
                        continue;
                    };
                    if let Ok(mut instrument) = handle.instrument.try_lock_ignore_poison() {
                        if let Some(instrument) = instrument.as_mut() {
                            match entry.target {
                                crate::piano_roll::MidiAutomationTarget::Cc(cc) => {
                                    instrument.control_change(
                                        cc,
                                        (value_percent / 100.0 * 127.0).round().clamp(0.0, 127.0)
                                            as u8,
                                    );
                                }
                                crate::piano_roll::MidiAutomationTarget::ModWheel => {
                                    instrument.control_change(
                                        1,
                                        (value_percent / 100.0 * 127.0).round().clamp(0.0, 127.0)
                                            as u8,
                                    );
                                }
                                crate::piano_roll::MidiAutomationTarget::PitchBend => {
                                    let bend = (((value_percent - 50.0) / 50.0) * 8191.0 + 8192.0)
                                        .round()
                                        .clamp(0.0, 16383.0)
                                        as u16;
                                    instrument.pitch_bend(bend);
                                }
                            }
                        }
                    }
                }
            }
        }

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
            note_offs,
            note_ons,
            master_gain_curve,
            last_master_gain,
            ..
        } = routing_scratch;
        master_gain_curve.resize(frame_count, 1.0);
        master_gain_curve.fill(1.0);
        *last_master_gain = ramp_gain(master_gain_curve, 0, 1, *last_master_gain, master);

        // Every track can now route to every other (1-to-N fan-out, any
        // channel to any channel — including for sidechaining), so this
        // is a real dependency graph: a track has to be fully rendered
        // (its own instrument, PLUS anything routed into it) before it
        // can hand its signal to whatever it feeds in turn. Snapshot the
        // graph once per callback as plain indices into `tracks`, into
        // `routing_scratch`'s own reused buffers (`RoutingScratch`'s own
        // doc comment) rather than allocating fresh ones every block —
        // `ensure_len` above already sized/cleared everything to `n`.
        for (i, track) in tracks.iter().enumerate() {
            if let Ok(targets) = track.route_targets.try_lock_ignore_poison() {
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

        // A sidechain tap (`EffectSlot::sidechain_source`,
        // `plans/P.Sidechain.md`) needs the exact same "source rendered
        // before consumer" ordering guarantee `route_targets` already
        // gets — but it must *never* join `out_edges`/`out_gains`
        // themselves: those two are also what the real per-track loop
        // below sums into `received_input` (the audible mix). A
        // sidechain source's audio must reach the consumer's *detector*
        // only, never its actual signal — see `EffectSlot::
        // sidechain_source`'s own doc comment. So this builds a
        // separate, ordering-only edge set, merged into `combined_
        // edges` below purely for the topological sort; `out_edges`
        // itself stays exactly what it was.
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

        // Kahn's algorithm: a track is only processed once every track
        // that feeds it already has been. Anything left over once the
        // queue empties is part of a routing cycle (or downstream of
        // one) — correct audio for a cyclic graph isn't well-defined
        // anyway, so those are just processed last, in whatever order
        // remains, rather than risking a hang over it.
        for edges in combined_edges.iter() {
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

        // Plugin-delay-compensation pre-pass: cheap, pure-scalar work
        // (no audio buffers touched), so — like the routing graph itself
        // above — it's simplest and safest to just recompute it fresh
        // every block rather than caching it and needing a separate
        // invalidation story for whenever a plugin's own reported
        // latency changes. Real linear-phase/oversampled plugins (this
        // project's own Parametric EQ's own Linear Phase mode among
        // them) add genuine processing latency that, until this pass
        // existed, was never compensated for anywhere in the mix — see
        // `plans/L.ClapExtensionsReview.md`'s own "Tier 1 #1" finding.
        //
        // `own_latency[i]`: this track's own instrument + effect chain
        // latency, in isolation. `effective_latency[i]`: `own_latency[i]`
        // plus whatever the *slowest* path feeding into it already
        // carries — computed in the same topological order as the real
        // per-track loop below, propagating forward through `out_edges`
        // exactly the way `received_input` audio itself does, so a
        // multi-hop routing chain (A -> B -> master) accumulates
        // correctly rather than only accounting for direct-to-master
        // latency. `compensation[i]` (global max minus this track's own
        // effective latency) is then applied to track `i`'s own final
        // output, once, right before it's distributed anywhere — so
        // every path into master ends up carrying the exact same total
        // latency, master itself included.
        for (i, track) in tracks.iter().enumerate() {
            let instrument_latency = track
                .instrument
                .try_lock_ignore_poison()
                .ok()
                .and_then(|g| g.as_ref().map(|inst| inst.latency_samples()))
                .unwrap_or(0);
            own_latency[i] = instrument_latency + track.effects.total_latency_samples();
        }
        compute_latency_compensation_into(
            own_latency,
            order,
            out_edges,
            incoming_max_latency,
            effective_latency,
            compensation,
        );

        // Pass zero: clear every track's incoming-routing accumulator
        // before anything sums into it this callback — several tracks
        // can target the same one.
        for track in tracks.iter() {
            if let Ok(mut received) = track.received_input.try_lock_ignore_poison() {
                if received.len() != output.len() {
                    received.resize(output.len(), 0.0);
                } else {
                    received.fill(0.0);
                }
            }
        }

        // Resolves an `EffectSlot::sidechain_source` track id to that
        // track's own most recent `sidechain_tap`, copied into the
        // caller-owned `scratch` buffer (resized in place, never a
        // fresh `Vec` — see `sidechain_scratch`'s own doc comment on
        // `mix_callback`'s parameter list) rather than returned as a
        // new allocation. This used to `.clone()` a fresh `Vec` on
        // every single call — a real heap allocation on the audio
        // thread, once per sidechain-consuming effect slot, every
        // block. Safe to reuse one buffer across every slot/track that
        // calls this within one callback: `EffectChain::process`'s own
        // per-slot loop is strictly sequential (never two slots'
        // lookups overlapping), and the topological order above already
        // guarantees a source track's tap for *this* block is fully
        // written before any consumer reaches it — `try_lock` failing,
        // or the id simply not resolving to a live track, both just
        // read as "no sidechain signal" (returns `false`, leaving
        // `scratch` untouched) the same way the plugins themselves
        // already treat an unconnected sidechain port.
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
            if track.muted.load(Ordering::Relaxed) {
                continue;
            }
            let in_gain = load_f32(&track.input_gain_bits) / 100.0;

            track_scratch.fill(0.0);

            // Instruments render live regardless of transport state, so a
            // MIDI keyboard (or the test-note button) can be monitored
            // while the project is stopped, same as any real DAW. Gain
            // here is just `in_gain` (mono-equivalent, no pan split yet)
            // — pan and the output fader apply once, uniformly, further
            // down, after anything routed in has been folded in too.
            if let Ok(mut instrument) = track.instrument.try_lock_ignore_poison() {
                if let Some(instrument) = instrument.as_mut() {
                    // Live input first (a held key, the test-note
                    // button, a clip preview), regardless of transport.
                    track.drain_live_events(instrument.as_mut());
                    // Piano-roll/sample-clip playback, sample-accurate:
                    // every onset and note-off inside this block reaches
                    // the instrument with its own frame offset
                    // (`Instrument::note_on_at`/`note_off_at`).
                    if is_playing {
                        let block_start = base_sample as i64;
                        let block_end = block_start + frame_count as i64;

                        note_offs.clear();
                        note_ons.clear();

                        // Onsets first, then the note-off sweep, both
                        // deferred so their delivery order can be fixed
                        // up: a pitch still sounding from an earlier
                        // note gets that note's own note-off no later
                        // than the new onset, delivered before it. The
                        // sweep runs *after* the onset scan so a note
                        // ending in this block isn't first marked
                        // inactive and then re-fired as a "catch-up"
                        // onset (it still ends after `block_start`).
                        if let Ok(notes) = track.midi_notes.try_lock_ignore_poison() {
                            for note in notes.iter() {
                                let start_sample =
                                    beats_to_sample(note.start_beat as f64, tempo64, sr64);
                                let end_sample = beats_to_sample(
                                    note.start_beat as f64 + note.length_beats as f64,
                                    tempo64,
                                    sr64,
                                );
                                let ordinary_onset =
                                    start_sample >= block_start && start_sample < block_end;
                                // The note's start already passed without
                                // it firing: playback started or jumped
                                // past it, or a tempo change moved it.
                                // `!is_note_active` alone decides — it
                                // also lets two genuinely overlapping
                                // same-pitch notes both trigger via
                                // `ordinary_onset`.
                                let catch_up_onset = start_sample < block_start
                                    && end_sample > block_start
                                    && !track.is_note_active(note.note);
                                if ordinary_onset || catch_up_onset {
                                    let offset = if ordinary_onset {
                                        block_offset(start_sample, block_start, frame_count)
                                    } else {
                                        0
                                    };
                                    queue_onset(
                                        track,
                                        note_offs,
                                        note_ons,
                                        note.note,
                                        note.velocity,
                                        offset,
                                        end_sample,
                                        block_start,
                                        frame_count,
                                    );
                                }
                            }
                        }
                        // Sample-clip playback: the same onset scan,
                        // triggering a fixed note/velocity (see
                        // `PlacedSampleNote`) on the bundled Sampler —
                        // an always-empty list on any other track kind.
                        if let Ok(notes) = track.sample_notes.try_lock_ignore_poison() {
                            for note in notes.iter() {
                                let start_sample =
                                    beats_to_sample(note.start_beat as f64, tempo64, sr64);
                                let end_sample = beats_to_sample(
                                    note.start_beat as f64 + note.length_beats as f64,
                                    tempo64,
                                    sr64,
                                );
                                let ordinary_onset =
                                    start_sample >= block_start && start_sample < block_end;
                                let catch_up_onset = start_sample < block_start
                                    && end_sample > block_start
                                    && !track.is_note_active(SAMPLE_CLIP_TRIGGER_NOTE);
                                if ordinary_onset || catch_up_onset {
                                    // How far into the sample this trigger
                                    // begins: the clip's trim, plus — on a
                                    // catch-up — how far past the clip's
                                    // nominal start this block already is.
                                    let extra_beats = if catch_up_onset {
                                        ((block_start as f64 / sr64 / 60.0 * tempo64)
                                            - note.start_beat as f64)
                                            .max(0.0)
                                    } else {
                                        0.0
                                    };
                                    let offset_beats = note.trim_start_beats as f64 + extra_beats;
                                    let offset_fraction = if note.natural_length_beats > 0.0 {
                                        (offset_beats / note.natural_length_beats as f64)
                                            .clamp(0.0, 1.0)
                                            as f32
                                    } else {
                                        0.0
                                    };
                                    if let Some(clap_instrument) = instrument
                                        .as_any_mut()
                                        .downcast_mut::<crate::clap_host::ClapInstrument>(
                                    ) {
                                        clap_instrument
                                            .set_param_by_name("Start Offset", offset_fraction);
                                    }
                                    let offset = if ordinary_onset {
                                        block_offset(start_sample, block_start, frame_count)
                                    } else {
                                        0
                                    };
                                    queue_onset(
                                        track,
                                        note_offs,
                                        note_ons,
                                        SAMPLE_CLIP_TRIGGER_NOTE,
                                        127,
                                        offset,
                                        end_sample,
                                        block_start,
                                        frame_count,
                                    );
                                }
                            }
                        }
                        for &(pitch, offset) in note_offs.iter() {
                            instrument.note_off_at(pitch, offset);
                        }
                        for &(pitch, velocity, offset) in note_ons.iter() {
                            instrument.note_on_at(pitch, velocity, offset);
                        }
                        // Note-off sweep: every pitch whose scheduled
                        // deadline falls inside (or, after a tempo
                        // change, before) this block. Frozen at onset
                        // time (`TrackHandle::scheduled_off_sample`) so a
                        // tempo change can't move a deadline behind the
                        // playhead and leave the note stuck on.
                        for pitch in 0u8..128 {
                            let due_at = track.scheduled_note_off_sample(pitch);
                            if due_at < i64::MAX && due_at < block_end {
                                track.mark_note_off(pitch);
                                track.clear_scheduled_note_off(pitch);
                                instrument.note_off_at(
                                    pitch,
                                    block_offset(due_at, block_start, frame_count),
                                );
                            }
                        }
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
                        store_f32(
                            &track.instrument_cpu_load_bits,
                            (render_start.elapsed().as_secs_f64() / budget_secs * 100.0) as f32,
                        );
                    }
                } else {
                    // No instrument loaded on this track (any more) —
                    // 0%, not whatever the last-loaded one's reading
                    // happened to be.
                    store_f32(&track.instrument_cpu_load_bits, 0.0);
                }
            }

            // Fold in whatever's routed into this track from
            // already-processed upstream tracks (guaranteed by the
            // topological order above) — already scaled by each
            // individual connection's own gain as it was forwarded (see
            // below), so this is a plain sum, not scaled again by
            // `in_gain` (that knob now only trims this track's own
            // instrument, above).
            if let Ok(received) = track.received_input.try_lock_ignore_poison() {
                if received.len() == track_scratch.len() {
                    for (d, s) in track_scratch.iter_mut().zip(received.iter()) {
                        *d += *s;
                    }
                }
            }

            // Insert effects run on the combined signal — post-gain,
            // pre-mix — before it's forwarded onward.
            track.effects.process(
                track_scratch,
                out_channels,
                sample_rate,
                &transport,
                base_sample,
                sidechain_scratch,
                &mut sidechain_lookup,
            );

            // Publish this block's post-effects, pre-fader signal for
            // any other track's sidechain-aware effect to read — see
            // `sidechain_tap`'s own doc comment for why this happens
            // here specifically (after effects, before the fader/pan
            // stage just below).
            if let Ok(mut tap) = track.sidechain_tap.try_lock_ignore_poison() {
                if tap.len() != track_scratch.len() {
                    tap.resize(track_scratch.len(), 0.0);
                }
                tap.copy_from_slice(track_scratch);
            }

            // This track's own fader/pan — applied once, uniformly, to
            // everything on the strip, same as a bus's fader on a real
            // mixing desk controls its whole summed signal at once.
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

            // Plugin-delay-compensation: shift this track's own final
            // output by `compensation[i]` samples (computed in the pre-
            // pass above) so it arrives time-aligned with whatever
            // track in this mix carries the most cumulative plugin
            // latency — applied once, here, before this track's signal
            // goes anywhere (master or a routed target), so every
            // downstream consumer sees the already-aligned version.
            // `.max(1.0)`, never `0.0`: `DelayLine::read` reads *behind*
            // the most recent write, so reading exactly what was just
            // written needs a tiny nonzero floor, same reasoning
            // `plugins/slimphony_reverb`'s own predelay uses for the
            // identical reason. Inaudible (a single sample) for
            // whichever track turns out to be the slowest one and so
            // needs no real compensation at all.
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

            // For the mixer's volume-knob VU meter — this track's own
            // final level, exactly what its fader/pan just produced,
            // before it's summed into anything downstream.
            store_f32(
                &track.level_dbfs_bits,
                crate::metering::dbfs_peak(track_scratch),
            );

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

    // Master bus insert effects: run once on the fully summed mix, after
    // every track's own chain, before the final master pan stage.
    // Sidechain not wired up here yet (`plans/P.Sidechain.md`'s own
    // scope cut): this runs after the `tracks.try_lock()` block above
    // has already released its guard, and every per-track `sidechain_
    // tap` lives behind that same lock — reaching one from here would
    // mean re-locking `tracks` a second time per callback just for
    // Master's own chain. The Routing tab is gated off for Master's
    // own effect slots for exactly this reason (`ui/effects_ui.rs`), so
    // this always resolving to "no signal" is consistent with what the
    // UI actually offers today, not a silent gap.
    master_effects.process(
        output,
        out_channels,
        sample_rate,
        &transport,
        base_sample,
        sidechain_scratch,
        &mut |_source_id, _scratch| false,
    );

    // Master pan: a final stereo balance applied once, after all per-track
    // mixing, rather than a per-track parameter — same knob shape as every
    // other mixer strip, but it acts on the whole bus.
    if out_channels >= 2 {
        let master_pan = (load_f32(master_pan_bits) / 100.0).clamp(0.0, 1.0);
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

    // Hard clip: the final safety net on the actual output device, after
    // every fader, pan, and effect above has already had its say. Loud
    // instruments/effects stacking up can otherwise sum well past full
    // scale — clamping here (rather than, say, a soft limiter) is
    // deliberately simple and unmissable, since the whole point is
    // protecting speakers/ears from a spike, not shaping the sound.
    // Oversampled per `oversampling_factor_bits` (see `oversampling`'s
    // own module doc) — clipping right at the output rate would fold
    // whatever harmonics it generates straight back down as audible
    // aliasing; running it at a higher rate first pushes those above
    // the original Nyquist, where the downsample filter removes them.
    let oversampling_factor = oversampling_factor_bits.load(Ordering::Relaxed);
    for (ch, sampler) in oversamplers.iter_mut().enumerate().take(out_channels) {
        sampler.process_clip_interleaved(output, ch, out_channels, oversampling_factor);
    }

    // For the mixer's Master volume-knob VU meter — after the hard clip,
    // so this can never itself read past 0dBFS.
    store_f32(master_level_dbfs_bits, crate::metering::dbfs_peak(output));

    // For the Master loudness chart's LUFS/dB(A) states — also after the
    // hard clip, same reasoning as the peak reading above. Each output
    // channel is filtered through its own weighting-filter instance (not
    // the interleaved stream through one shared filter — see
    // `master_a_weighting`/`master_k_weighting`'s own doc comment), then
    // combined as BS.1770 does for a set of equally-weighted channels:
    // the mean of each channel's own mean-square.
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
        store_f32(master_level_lufs_bits, lufs);

        let a_mean_sq = a_mean_sq_sum / out_channels as f64;
        let dba = if a_mean_sq > 0.0 {
            (10.0 * a_mean_sq.log10()) as f32
        } else {
            f32::NEG_INFINITY
        };
        store_f32(master_level_dba_bits, dba);
    }

    if is_playing {
        // The GUI pushes this every frame from its own idea of the
        // song's length (`SlimphonyApp::song_length_bars`), rounded up
        // to a full bar and floored at `TIMELINE_BARS` — replacing the
        // fixed `total_beats(time_sig)` this used to always wrap at
        // regardless of actual content.
        let loop_length_beats = load_f32(loop_length_beats_bits).max(1.0);
        let total_samples = beats_to_sample(loop_length_beats as f64, tempo64, sr64) as u64;
        let new_pos = base_sample + frame_count as u64;
        let wrapped = if total_samples > 0 {
            new_pos % total_samples
        } else {
            new_pos
        };
        // A real wrap happened this block if the position rolled past
        // the loop's end — flagged for the GUI thread to notice next
        // frame and send note-offs for everything still held on every
        // instrument (`AudioEngine::stop_all_notes`). Can't do that
        // directly here: it locks a `Mutex` blockingly and calls CLAP
        // `note_off`, which is main-thread-only — not something this
        // real-time callback is allowed to do.
        if total_samples > 0 && new_pos >= total_samples {
            loop_wrapped.store(true, Ordering::Relaxed);
        }
        playhead_samples.store(wrapped, Ordering::Relaxed);
    }

    report_load(frame_count);
}

/// Source samples considered on each side of every output sample by
/// `resample_stereo_sinc` — 64 taps total. Offline, so the cost is
/// irrelevant; the width buys a sharp cutoff (well under -80dB stopband
/// with the Blackman window) so a 96kHz file downsampled to 48kHz
/// doesn't alias, and a 44.1kHz one upsampled to 48kHz keeps its top
/// octave.
const IMPORT_SINC_HALF_WIDTH: usize = 32;

/// Band-limited sample-rate conversion of an interleaved stereo buffer,
/// via `resampling::sinc_interpolate` — the same windowed-sinc kernel
/// the Sampler plays back with. When downsampling, the kernel's cutoff
/// is scaled to the *target* Nyquist so content above it is removed
/// rather than folded back (plain linear interpolation, which this
/// replaced, did no filtering at all).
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

/// Decodes any audio file `symphonia` supports (WAV, AIFF, FLAC, MP3,
/// AAC, OGG/Vorbis — see the `symphonia` feature list in `Cargo.toml`),
/// downmixed to interleaved stereo, plus its native sample rate. Split out
/// of `load_audio_file_resampled` so the format-probing/decoding half (the
/// part that actually differs per file type) stays separate from the
/// resampling half (which doesn't care what the source format was).
pub(crate) fn decode_audio_file(path: &Path) -> Result<(Vec<f32>, u32), String> {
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

    let mut stereo_src: Vec<f32> = Vec::new();
    let mut src_rate: Option<u32> = None;
    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            // A truncated/corrupt trailing packet or a clean end of
            // stream both surface as an IO error here — either way,
            // stop decoding and keep whatever was already gathered
            // rather than failing the whole load over it.
            Err(SymphoniaError::IoError(_)) => break,
            Err(e) => return Err(e.to_string()),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            // A single bad packet mid-stream shouldn't sink an
            // otherwise-decodable file.
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(e) => return Err(e.to_string()),
        };
        let spec = *decoded.spec();
        src_rate.get_or_insert(spec.rate);
        let mut sample_buf = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
        sample_buf.copy_interleaved_ref(decoded);
        let samples = sample_buf.samples();
        let channels = spec.channels.count().max(1);
        for frame in samples.chunks(channels) {
            let (l, r) = if channels == 1 {
                (frame[0], frame[0])
            } else {
                (frame[0], frame[1])
            };
            stereo_src.push(l);
            stereo_src.push(r);
        }
    }

    let src_rate = src_rate.ok_or("file contained no decodable audio")?;
    Ok((stereo_src, src_rate))
}

/// Loads any supported audio file (see `decode_audio_file`), downmixes to
/// stereo, and linearly resamples it to `target_sample_rate` so the audio
/// callback never has to resample (or allocate) per-frame.
pub fn load_audio_file_resampled(
    path: &Path,
    target_sample_rate: u32,
) -> Result<Arc<AudioBuffer>, String> {
    let (stereo_src, src_rate) = decode_audio_file(path)?;
    let frame_count_src = stereo_src.len() / 2;

    let resampled = if src_rate == target_sample_rate || frame_count_src == 0 {
        stereo_src
    } else {
        resample_stereo_sinc(&stereo_src, src_rate, target_sample_rate)
    };

    let frames = resampled.len() / 2;
    Ok(Arc::new(AudioBuffer {
        samples: resampled,
        frames,
    }))
}

/// Writes `interleaved` (stereo, left/right pairs) out as a plain
/// 32-bit IEEE-float WAV file — a fixed 44-byte RIFF/WAVE/fmt/data
/// header (format tag 3), no extra chunks. The one place outside
/// `plugins/slimphony_recorder` itself that needs to *write* audio
/// rather than just decode it (`ui/recorder_ui.rs`'s "send a trimmed
/// selection to the sample library" / drag-a-selection-to-a-track
/// features) — hand-rolled rather than pulling in a WAV-writing
/// dependency for one call site, same reasoning as the Recorder
/// plugin's own `WavFile` (a separate implementation; nothing can be
/// shared across the `cdylib` plugin boundary).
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

/// A fixed, moderate resolution for any cached waveform summary — see
/// `compute_waveform_peaks`. Coarse enough to stay cheap to compute once
/// and to keep around for the life of a `SampleLibraryClip` entry
/// (`main.rs`), fine enough to still read as a real waveform shape once
/// stretched across a placed clip's own box on the timeline.
pub const WAVEFORM_PEAK_POINTS: usize = 200;

/// Downsamples `buffer` (interleaved stereo) into `num_points` (min, max)
/// pairs of its mono-summed (L+R)/2 signal, each spanning an equal slice
/// of the buffer's frames — the standard "waveform overview" shape a
/// DAW draws inside a clip box, computed once (see `WAVEFORM_PEAK_
/// POINTS`'s own doc comment for why once, not per-frame) rather than
/// redecoding/rescanning the full sample every time it's drawn. Empty if
/// the buffer has no frames.
pub fn compute_waveform_peaks(buffer: &AudioBuffer, num_points: usize) -> Vec<(f32, f32)> {
    if buffer.frames == 0 || num_points == 0 {
        return Vec::new();
    }
    let mut peaks = Vec::with_capacity(num_points);
    for i in 0..num_points {
        let start = i * buffer.frames / num_points;
        let end = ((i + 1) * buffer.frames / num_points)
            .max(start + 1)
            .min(buffer.frames);
        let mut lo = 0.0f32;
        let mut hi = 0.0f32;
        for frame in start..end {
            let mono = (buffer.samples[frame * 2] + buffer.samples[frame * 2 + 1]) * 0.5;
            lo = lo.min(mono);
            hi = hi.max(mono);
        }
        peaks.push((lo, hi));
    }
    peaks
}

/// Regression coverage for multi-format audio loading — `test_fixtures/`
/// holds the same few seconds of a self-generated tone (not a
/// third-party sample, unlike `assets/samples/`, so it's safe to commit)
/// re-encoded into every format `decode_audio_file` is supposed to
/// support, committed alongside the code specifically so this doesn't
/// depend on `assets/` (gitignored) or anything downloaded at test time.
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

    /// `write_wav_stereo_f32` is the write-side counterpart used by
    /// `ui/recorder_ui.rs` to export a trimmed selection — this checks
    /// the file it produces round-trips exactly through `decode_audio_
    /// file` (same sample rate, same frame count, same sample values),
    /// since that's the only thing that matters for a Recorder take's
    /// selection to end up correctly registered in the sample library.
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

    #[test]
    fn write_wav_stereo_f32_round_trips_through_decode_audio_file() {
        let path = std::env::temp_dir().join(format!(
            "slimphony_test_write_wav_{}.wav",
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

/// Regression coverage for the mixer routing "bus" feature — calls
/// `mix_callback` directly (it's a plain function taking explicit refs,
/// not tied to a real cpal stream) with fabricated tracks and a trivial
/// constant-signal test instrument, so bus summing can be verified
/// without a real CLAP plugin or an actual audio device. Added alongside
/// the feature rather than after, per the same "test what just got built
/// or fixed" pattern as `main.rs`'s `midi_instance_drag_tests`.
#[cfg(test)]
mod bus_routing_tests {
    use super::*;

    /// Emits a constant, silence-free signal on every render call
    /// regardless of note state — just enough to prove a signal path
    /// exists end to end, without needing a real instrument.
    struct ConstantInstrument;
    impl Instrument for ConstantInstrument {
        fn note_on(&mut self, _note: u8, _velocity: u8) {}
        fn note_off(&mut self, _note: u8) {}
        fn render(
            &mut self,
            output: &mut [f32],
            out_channels: usize,
            _sample_rate: u32,
            gain_l: f32,
            gain_r: f32,
            _transport: &crate::instrument::TransportInfo,
        ) {
            for frame in output.chunks_mut(out_channels) {
                if let [l, r, ..] = frame {
                    *l += gain_l;
                    *r += gain_r;
                }
            }
        }
        fn reset(&mut self) {}
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }

    /// Records every `note_on`/`note_off` pitch it receives — used to
    /// verify `mix_callback`'s onset/offset scheduling (including the
    /// mid-note catch-up path, and a note-off deadline surviving a
    /// mid-note tempo change) without needing a real CLAP plugin. `off`
    /// defaults to a fresh, unshared recorder for tests that only care
    /// about onsets (the existing majority) — `with_off_tracking`
    /// swaps in a caller-kept clone for the ones that also need it.
    struct NoteTrackingInstrument {
        on: Arc<Mutex<Vec<u8>>>,
        off: Arc<Mutex<Vec<u8>>>,
    }
    impl NoteTrackingInstrument {
        fn with_off_tracking(on: Arc<Mutex<Vec<u8>>>, off: Arc<Mutex<Vec<u8>>>) -> Self {
            Self { on, off }
        }
    }
    impl Instrument for NoteTrackingInstrument {
        fn note_on(&mut self, note: u8, _velocity: u8) {
            self.on.lock_ignore_poison().push(note);
        }
        fn note_off(&mut self, note: u8) {
            self.off.lock_ignore_poison().push(note);
        }
        fn render(
            &mut self,
            _output: &mut [f32],
            _out_channels: usize,
            _sample_rate: u32,
            _gain_l: f32,
            _gain_r: f32,
            _transport: &crate::instrument::TransportInfo,
        ) {
        }
        fn reset(&mut self) {}
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }

    /// One callback's worth of shared mixer state, fabricated directly
    /// rather than via a real `AudioEngine`/cpal stream.
    struct MixHarness {
        tracks: Mutex<Vec<Arc<TrackHandle>>>,
        playing: AtomicBool,
        playhead_samples: AtomicU64,
        tempo_bpm_bits: AtomicU32,
        time_sig_num: AtomicU32,
        time_sig_den: AtomicU32,
        loop_length_beats_bits: AtomicU32,
        oversampling_factor_bits: AtomicU32,
        cpu_load_bits: AtomicU32,
        master_volume_bits: AtomicU32,
        master_pan_bits: AtomicU32,
        master_level_dbfs_bits: AtomicU32,
        master_level_lufs_bits: AtomicU32,
        master_level_dba_bits: AtomicU32,
        master_effects: EffectChain,
        automation_tracks: Mutex<Vec<crate::automation::PlacedAutomationTrack>>,
        midi_automation: Mutex<Vec<crate::automation::PlacedMidiAutomation>>,
        pending_seek: Mutex<Option<u64>>,
        loop_wrapped: AtomicBool,
        preview: PreviewPlayer,
        /// Persisted across `render_block` calls, same as the real
        /// `build_stream`'s own local — see `RoutingScratch`'s own doc
        /// comment. Needed (not just a fresh one per call) for
        /// `alloc_tracking_tests` below to actually exercise the reuse
        /// this scratch exists for; every other test using this harness
        /// benefits from the more faithful modeling too.
        routing_scratch: Mutex<RoutingScratch>,
    }

    impl MixHarness {
        fn new(tracks: Vec<Arc<TrackHandle>>) -> Self {
            Self {
                tracks: Mutex::new(tracks),
                playing: AtomicBool::new(false),
                playhead_samples: AtomicU64::new(0),
                tempo_bpm_bits: AtomicU32::new(120f32.to_bits()),
                time_sig_num: AtomicU32::new(4),
                time_sig_den: AtomicU32::new(4),
                loop_length_beats_bits: AtomicU32::new(total_beats(4).to_bits()),
                // 1x — a plain clip with no filtering (see
                // `oversampling::ChannelOversampler::process_clip`),
                // so existing tests asserting exact clipped sample
                // values stay correct unaffected by oversampling.
                oversampling_factor_bits: AtomicU32::new(1),
                cpu_load_bits: AtomicU32::new(0f32.to_bits()),
                master_volume_bits: AtomicU32::new(100f32.to_bits()),
                master_pan_bits: AtomicU32::new(50f32.to_bits()),
                master_level_dbfs_bits: AtomicU32::new(f32::NEG_INFINITY.to_bits()),
                master_level_lufs_bits: AtomicU32::new(f32::NEG_INFINITY.to_bits()),
                master_level_dba_bits: AtomicU32::new(f32::NEG_INFINITY.to_bits()),
                master_effects: EffectChain::new(),
                automation_tracks: Mutex::new(Vec::new()),
                midi_automation: Mutex::new(Vec::new()),
                pending_seek: Mutex::new(None),
                loop_wrapped: AtomicBool::new(false),
                preview: PreviewPlayer::new(),
                routing_scratch: Mutex::new(RoutingScratch::new()),
            }
        }

        /// Renders one 256-frame stereo block and returns it.
        fn render_block(&self) -> Vec<f32> {
            let mut output = vec![0.0f32; 256 * 2];
            let mut track_scratch = Vec::new();
            let mut sidechain_scratch = Vec::new();
            let mut routing_scratch = self.routing_scratch.lock_ignore_poison();
            let mut a_weighting: Vec<crate::metering::AWeighting> = (0..2)
                .map(|_| crate::metering::AWeighting::new(48000.0))
                .collect();
            let mut k_weighting: Vec<crate::metering::KWeighting> = (0..2)
                .map(|_| crate::metering::KWeighting::new(48000.0))
                .collect();
            let mut oversamplers: Vec<crate::oversampling::ChannelOversampler> = (0..2)
                .map(|_| crate::oversampling::ChannelOversampler::new(256))
                .collect();
            mix_callback(
                &mut output,
                2,
                48000,
                &self.playing,
                &self.playhead_samples,
                &self.tempo_bpm_bits,
                &self.time_sig_num,
                &self.time_sig_den,
                &self.loop_length_beats_bits,
                &self.oversampling_factor_bits,
                &self.master_volume_bits,
                &self.master_pan_bits,
                &self.master_level_dbfs_bits,
                &self.master_level_lufs_bits,
                &self.master_level_dba_bits,
                &self.tracks,
                &self.master_effects,
                &mut track_scratch,
                &mut sidechain_scratch,
                &mut routing_scratch,
                &mut a_weighting,
                &mut k_weighting,
                &mut oversamplers,
                &self.cpu_load_bits,
                &self.automation_tracks,
                &self.midi_automation,
                &self.pending_seek,
                &self.loop_wrapped,
                &self.preview,
            );
            output
        }
    }

    /// Records every note event with the intra-block offset it was
    /// delivered at, `(pitch, is_on, offset)`, in delivery order.
    struct OffsetTrackingInstrument {
        events: Arc<Mutex<Vec<(u8, bool, u32)>>>,
    }
    impl Instrument for OffsetTrackingInstrument {
        fn note_on(&mut self, note: u8, velocity: u8) {
            self.note_on_at(note, velocity, 0);
        }
        fn note_off(&mut self, note: u8) {
            self.note_off_at(note, 0);
        }
        fn note_on_at(&mut self, note: u8, _velocity: u8, offset_frames: u32) {
            self.events
                .lock_ignore_poison()
                .push((note, true, offset_frames));
        }
        fn note_off_at(&mut self, note: u8, offset_frames: u32) {
            self.events
                .lock_ignore_poison()
                .push((note, false, offset_frames));
        }
        fn render(
            &mut self,
            _output: &mut [f32],
            _out_channels: usize,
            _sample_rate: u32,
            _gain_l: f32,
            _gain_r: f32,
            _transport: &crate::instrument::TransportInfo,
        ) {
        }
        fn reset(&mut self) {}
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }

    /// 120 BPM at 48kHz: one beat is 24000 samples, so a note placed at
    /// sample 100 must reach the instrument at offset 100 of the first
    /// 256-frame block, and its end at sample 180 in the same block.
    #[test]
    fn notes_are_delivered_with_their_sample_offset_inside_the_block() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let track = TrackHandle::new(1);
        track.set_instrument(Some(Box::new(OffsetTrackingInstrument {
            events: events.clone(),
        })));
        track.set_midi_notes(vec![PlacedMidiNote {
            start_beat: 100.0 / 24000.0,
            length_beats: 80.0 / 24000.0,
            note: 60,
            velocity: 100,
        }]);
        let harness = MixHarness::new(vec![track]);
        harness.playing.store(true, Ordering::Relaxed);
        harness.render_block();
        assert_eq!(
            *events.lock_ignore_poison(),
            vec![(60, true, 100), (60, false, 180)]
        );
    }

    /// A note ending mid-block used to be re-fired as a "catch-up"
    /// onset in that same block (the sweep ran first, cleared its
    /// active flag, and the note still ended after `block_start`),
    /// giving every note a one-block blip at its end.
    #[test]
    fn a_note_ending_mid_block_is_released_once_and_not_retriggered() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let track = TrackHandle::new(1);
        track.set_instrument(Some(Box::new(OffsetTrackingInstrument {
            events: events.clone(),
        })));
        track.set_midi_notes(vec![PlacedMidiNote {
            start_beat: 0.0,
            length_beats: 300.0 / 24000.0,
            note: 60,
            velocity: 100,
        }]);
        let harness = MixHarness::new(vec![track]);
        harness.playing.store(true, Ordering::Relaxed);
        for _ in 0..3 {
            harness.render_block();
        }
        assert_eq!(
            *events.lock_ignore_poison(),
            vec![(60, true, 0), (60, false, 44)]
        );
    }

    /// Two overlapping same-pitch notes across a block boundary: the
    /// first one's note-off (due at sample 300, offset 44 of block 2)
    /// is pulled forward to the second's onset (sample 280, offset 24)
    /// and delivered *before* it, so the retrigger isn't cut short.
    #[test]
    fn an_overlapping_same_pitch_retrigger_gets_off_then_on_at_the_new_onset() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let track = TrackHandle::new(1);
        track.set_instrument(Some(Box::new(OffsetTrackingInstrument {
            events: events.clone(),
        })));
        track.set_midi_notes(vec![
            PlacedMidiNote {
                start_beat: 0.0,
                length_beats: 300.0 / 24000.0,
                note: 60,
                velocity: 100,
            },
            PlacedMidiNote {
                start_beat: 280.0 / 24000.0,
                length_beats: 2.0,
                note: 60,
                velocity: 100,
            },
        ]);
        let harness = MixHarness::new(vec![track]);
        harness.playing.store(true, Ordering::Relaxed);
        harness.render_block();
        harness.render_block();
        assert_eq!(
            *events.lock_ignore_poison(),
            vec![(60, true, 0), (60, false, 24), (60, true, 24)]
        );
    }

    /// A fader move must ramp across the next block, not step: after
    /// one block at full volume, dropping the fader to zero yields a
    /// block that starts near full level and ends near silence.
    #[test]
    fn a_fader_move_ramps_across_the_block_instead_of_stepping() {
        let track = TrackHandle::new(1);
        track.set_instrument(Some(Box::new(ConstantInstrument)));
        track.set_input_gain(100.0);
        track.set_output_gain(100.0);
        let harness = MixHarness::new(vec![track.clone()]);
        // Full level here is 0.5: the track's centered pan and the
        // master's centered pan each contribute sqrt(0.5).
        let first = harness.render_block();
        assert!(
            (first[0] - 0.5).abs() < 0.01,
            "first block should be at full level, got {}",
            first[0]
        );
        track.set_output_gain(0.0);
        let second = harness.render_block();
        let start = second[0];
        let mid = second[128 * 2];
        let end = second[255 * 2];
        assert!(
            start > 0.45,
            "the ramp should start near the old level, got {start}"
        );
        assert!(
            mid > 0.2 && mid < 0.3,
            "halfway through the block the gain should be about half, got {mid}"
        );
        assert!(
            end.abs() < 0.01,
            "the ramp should end at the new level, got {end}"
        );
        let third = harness.render_block();
        assert!(
            third.iter().all(|&s| s == 0.0),
            "once settled the new level applies to the whole block"
        );
    }

    #[test]
    fn flush_denormals_makes_a_subnormal_product_exactly_zero() {
        enable_flush_denormals();
        let tiny = std::hint::black_box(f32::MIN_POSITIVE / 4.0);
        let product = std::hint::black_box(tiny) * std::hint::black_box(0.5);
        assert_eq!(
            product, 0.0,
            "with FTZ/DAZ on, a subnormal result must flush to exactly zero"
        );
    }

    /// Panics inside `render` exactly once (its first call), then behaves
    /// like `ConstantInstrument` — models a plugin bug that
    /// `build_stream`'s `catch_unwind` is meant to survive.
    struct PanicOnceInstrument {
        panicked: bool,
    }
    impl Instrument for PanicOnceInstrument {
        fn note_on(&mut self, _note: u8, _velocity: u8) {}
        fn note_off(&mut self, _note: u8) {}
        fn render(
            &mut self,
            output: &mut [f32],
            _out_channels: usize,
            _sample_rate: u32,
            gain_l: f32,
            _gain_r: f32,
            _transport: &crate::instrument::TransportInfo,
        ) {
            if !self.panicked {
                self.panicked = true;
                panic!("simulated plugin crash inside render");
            }
            for s in output.iter_mut() {
                *s += gain_l;
            }
        }
        fn reset(&mut self) {}
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }

    /// The panic unwinds through the callback's live guards on `tracks`
    /// and the track's `instrument`, poisoning both. With plain
    /// `try_lock()` every later block would see `Err(Poisoned)` and mix
    /// nothing, forever — `lock::LockIgnorePoison` is what makes the
    /// next block render normally instead.
    #[test]
    fn a_panic_caught_in_one_block_does_not_silence_every_later_block() {
        let track = TrackHandle::new(1);
        track.set_instrument(Some(Box::new(PanicOnceInstrument { panicked: false })));
        track.set_input_gain(100.0);
        let harness = MixHarness::new(vec![track.clone()]);
        let first =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| harness.render_block()));
        assert!(first.is_err(), "the first block should have panicked");
        assert!(
            harness.tracks.is_poisoned(),
            "the panic should have poisoned the track-list mutex"
        );
        let second = harness.render_block();
        assert!(
            energy(&second) > 0.0,
            "the block after a caught panic must still carry the instrument's signal"
        );
    }

    fn energy(buf: &[f32]) -> f32 {
        buf.iter().map(|s| s.abs()).sum()
    }

    #[test]
    fn track_routed_to_a_bus_reaches_master_through_it() {
        let source = TrackHandle::new(0);
        source.set_instrument(Some(Box::new(ConstantInstrument)));
        source.set_input_gain(100.0);
        source.set_output_gain(100.0);
        source.set_pan(50.0);

        let bus = TrackHandle::new(0);
        bus.set_input_gain(100.0);
        bus.set_output_gain(100.0);
        bus.set_pan(50.0);

        source.set_route_targets(vec![(bus.clone(), 100.0)]);
        source.set_routes_to_master(false);

        let harness = MixHarness::new(vec![source, bus]);
        let output = harness.render_block();
        assert!(
            energy(&output) > 0.0,
            "expected the source track's signal to reach master via the bus, got silence"
        );
    }

    #[test]
    fn a_track_can_fan_out_to_master_and_a_bus_at_once() {
        // The 1-to-N case: a channel routed to both master directly *and*
        // a bus simultaneously (e.g. a normal send plus a sidechain-input
        // bus) should reach both, not just whichever was set last.
        let source = TrackHandle::new(0);
        source.set_instrument(Some(Box::new(ConstantInstrument)));
        source.set_input_gain(100.0);
        source.set_output_gain(100.0);
        source.set_pan(50.0);

        let bus = TrackHandle::new(0);
        bus.set_input_gain(100.0);
        bus.set_output_gain(100.0);
        bus.set_pan(50.0);
        // The bus's own effect on `output` only shows up through this
        // route -- give it a distinctive output gain so a test can tell
        // whether its contribution actually landed, not just the
        // source's own direct-to-master path.
        bus.set_output_gain(37.0);

        source.set_route_targets(vec![(bus.clone(), 100.0)]);
        source.set_routes_to_master(true);

        let reference = TrackHandle::new(0);
        reference.set_instrument(Some(Box::new(ConstantInstrument)));
        reference.set_input_gain(100.0);
        reference.set_output_gain(100.0);
        reference.set_pan(50.0);
        let direct_only = energy(&MixHarness::new(vec![reference]).render_block());

        let combined = energy(&MixHarness::new(vec![source, bus]).render_block());
        assert!(combined > direct_only, "expected the bus's contribution to add on top of the direct-to-master path, got {combined} (direct alone was {direct_only})");
    }

    /// Starting (or seeking) playback with the playhead already partway
    /// through a placed note used to leave it silent — the schedule only
    /// ever checked whether a note's *start* fell inside the block being
    /// rendered, so a start in the past (relative to a fresh/jumped
    /// playhead) was never caught by anything. `mix_callback`'s own
    /// `catch_up_onset` (gated on `!is_note_active`, not a since-removed
    /// `discontinuity` flag — see `plans/
    /// V.LatencyTempoMidStreamChanges.md` part 2) exists specifically to
    /// catch this.
    #[test]
    fn starting_playback_mid_note_still_triggers_it() {
        let on = Arc::new(Mutex::new(Vec::new()));
        let track = TrackHandle::new(0);
        track.set_instrument(Some(Box::new(NoteTrackingInstrument {
            on: on.clone(),
            off: Arc::new(Mutex::new(Vec::new())),
        })));
        track.set_input_gain(100.0);
        track.set_output_gain(100.0);
        track.set_pan(50.0);
        // At the harness's 120bpm, one beat is 24000 samples @ 48kHz — a
        // 4-beat-long note spans samples [0, 96000).
        track.set_midi_notes(vec![PlacedMidiNote {
            note: 60,
            velocity: 100,
            start_beat: 0.0,
            length_beats: 4.0,
        }]);

        let harness = MixHarness::new(vec![track]);
        harness.playing.store(true, Ordering::Relaxed);
        // Squarely inside the note, nowhere near its start sample.
        harness.playhead_samples.store(10_000, Ordering::Relaxed);
        harness.render_block();

        assert_eq!(*on.lock_ignore_poison(), vec![60], "expected the in-progress note to be triggered on the first block after the playhead jumped into the middle of it");
    }

    /// The catch-up path must fire only on the block right after a jump —
    /// not keep retriggering the same in-progress note on every
    /// subsequent block of ordinary, continuous playback.
    #[test]
    fn mid_note_catch_up_does_not_repeat_on_later_blocks() {
        let on = Arc::new(Mutex::new(Vec::new()));
        let track = TrackHandle::new(0);
        track.set_instrument(Some(Box::new(NoteTrackingInstrument {
            on: on.clone(),
            off: Arc::new(Mutex::new(Vec::new())),
        })));
        track.set_input_gain(100.0);
        track.set_output_gain(100.0);
        track.set_pan(50.0);
        track.set_midi_notes(vec![PlacedMidiNote {
            note: 60,
            velocity: 100,
            start_beat: 0.0,
            length_beats: 4.0,
        }]);

        let harness = MixHarness::new(vec![track]);
        harness.playing.store(true, Ordering::Relaxed);
        harness.playhead_samples.store(10_000, Ordering::Relaxed);
        harness.render_block();
        // A second, immediately-following block (the harness doesn't
        // actually advance `playhead_samples` itself — a real stream
        // would, via the engine's own playhead-advancing logic — so bump
        // it here by exactly one block's worth to simulate that).
        harness
            .playhead_samples
            .store(10_000 + 256, Ordering::Relaxed);
        harness.render_block();

        assert_eq!(
            *on.lock_ignore_poison(),
            vec![60],
            "expected exactly one note_on total, not a retrigger on the following continuous block"
        );
    }

    #[test]
    fn a_track_not_routed_anywhere_still_goes_straight_to_master() {
        // Guards the default path (no routing at all) against a
        // regression in the same rewrite that added bus routing.
        let source = TrackHandle::new(0);
        source.set_instrument(Some(Box::new(ConstantInstrument)));
        source.set_input_gain(100.0);
        source.set_output_gain(100.0);
        source.set_pan(50.0);

        let harness = MixHarness::new(vec![source]);
        let output = harness.render_block();
        assert!(
            energy(&output) > 0.0,
            "expected an unrouted track's signal to reach master directly"
        );
    }

    #[test]
    fn muting_a_bus_silences_everything_routed_into_it() {
        let source = TrackHandle::new(0);
        source.set_instrument(Some(Box::new(ConstantInstrument)));
        source.set_input_gain(100.0);
        source.set_output_gain(100.0);
        source.set_pan(50.0);

        let bus = TrackHandle::new(0);
        bus.set_input_gain(100.0);
        bus.set_output_gain(100.0);
        bus.set_pan(50.0);
        bus.set_muted(true);

        source.set_route_targets(vec![(bus.clone(), 100.0)]);
        source.set_routes_to_master(false);

        let harness = MixHarness::new(vec![source, bus]);
        let output = harness.render_block();
        assert_eq!(
            energy(&output),
            0.0,
            "muting the bus should silence the source routed into it too"
        );
    }

    #[test]
    fn a_routing_edges_own_gain_of_zero_silences_just_that_connection() {
        // The "0 = sidechain" marker lives on the connection itself now
        // (not a single shared knob on the destination) -- this pins down
        // that a zero edge gain is real attenuation, not a knob that does
        // nothing.
        let source = TrackHandle::new(0);
        source.set_instrument(Some(Box::new(ConstantInstrument)));
        source.set_input_gain(100.0);
        source.set_output_gain(100.0);
        source.set_pan(50.0);

        let bus = TrackHandle::new(0);
        bus.set_input_gain(100.0);
        bus.set_output_gain(100.0);
        bus.set_pan(50.0);

        source.set_route_targets(vec![(bus.clone(), 0.0)]);
        source.set_routes_to_master(false);

        let harness = MixHarness::new(vec![source, bus]);
        let output = harness.render_block();
        assert_eq!(
            energy(&output),
            0.0,
            "a routing edge with gain 0 should pass nothing through"
        );
    }

    #[test]
    fn two_sources_feeding_one_bus_at_different_gains_contribute_proportionally() {
        // The actual behavior this batch adds: each connection into a bus
        // carries its own gain, independent of every other connection
        // into that same bus.
        let quiet_source = TrackHandle::new(0);
        quiet_source.set_instrument(Some(Box::new(ConstantInstrument)));
        quiet_source.set_input_gain(100.0);
        quiet_source.set_output_gain(100.0);
        quiet_source.set_pan(50.0);

        let loud_source = TrackHandle::new(0);
        loud_source.set_instrument(Some(Box::new(ConstantInstrument)));
        loud_source.set_input_gain(100.0);
        loud_source.set_output_gain(100.0);
        loud_source.set_pan(50.0);

        let bus = TrackHandle::new(0);
        bus.set_input_gain(100.0);
        bus.set_output_gain(100.0);
        bus.set_pan(50.0);

        quiet_source.set_route_targets(vec![(bus.clone(), 25.0)]);
        quiet_source.set_routes_to_master(false);
        loud_source.set_route_targets(vec![(bus.clone(), 100.0)]);
        loud_source.set_routes_to_master(false);

        let quiet_only =
            energy(&MixHarness::new(vec![quiet_source.clone(), bus.clone()]).render_block());
        let loud_only =
            energy(&MixHarness::new(vec![loud_source.clone(), bus.clone()]).render_block());
        assert!(
            loud_only > quiet_only * 2.0,
            "expected the 100%-gain connection to contribute noticeably more than the 25%-gain one, got quiet={quiet_only} loud={loud_only}"
        );
    }

    #[test]
    fn master_output_is_hard_clipped_to_full_scale() {
        // Two full-gain sources summing at master should genuinely push
        // past +-1.0 pre-clip — this is the realistic "too many loud
        // things stacked up" scenario the hard clip exists to protect
        // speakers/ears from.
        let a = TrackHandle::new(0);
        a.set_instrument(Some(Box::new(ConstantInstrument)));
        a.set_input_gain(100.0);
        a.set_output_gain(100.0);
        a.set_pan(50.0);

        let b = TrackHandle::new(0);
        b.set_instrument(Some(Box::new(ConstantInstrument)));
        b.set_input_gain(100.0);
        b.set_output_gain(100.0);
        b.set_pan(50.0);

        let harness = MixHarness::new(vec![a, b]);
        harness
            .master_volume_bits
            .store(100f32.to_bits(), Ordering::Relaxed);
        let output = harness.render_block();

        assert!(output.iter().all(|&s| (-1.0..=1.0).contains(&s)), "expected every sample clamped within [-1.0, 1.0], found one outside that range: {output:?}");
        assert!(
            output.iter().any(|&s| s.abs() > 0.99),
            "expected the summed signal to actually reach the clip boundary, got max {:?}",
            output.iter().cloned().fold(0.0f32, |m, s| m.max(s.abs()))
        );
    }

    /// Regression guard for the fixed-8-bar loop this replaced: the
    /// playback loop must wrap at whatever `loop_length_beats_bits`
    /// says (pushed every frame from `SlimphonyApp::song_length_bars`),
    /// not the old `total_beats(time_sig)`/`TIMELINE_BARS` constant.
    #[test]
    fn playback_wraps_at_the_custom_loop_length_not_the_old_fixed_span() {
        // 120 BPM: 1 beat = 0.5s = 24000 samples @ 48000Hz, so a 2-beat
        // loop is 48000 samples — tiny next to the old fixed span (8
        // bars @ 4/4 = 32 beats = 768000 samples), so wrapping this
        // early only happens if the loop point really tracks the
        // custom value instead of that constant.
        let harness = MixHarness::new(vec![]);
        harness
            .tempo_bpm_bits
            .store(120f32.to_bits(), Ordering::Relaxed);
        harness
            .loop_length_beats_bits
            .store(2.0f32.to_bits(), Ordering::Relaxed);
        harness.playing.store(true, Ordering::Relaxed);
        // 200 samples before the loop point, so this one 256-frame
        // block crosses it.
        harness
            .playhead_samples
            .store(48000 - 200, Ordering::Relaxed);
        harness.render_block();
        let after = harness.playhead_samples.load(Ordering::Relaxed);
        assert_eq!(
            after,
            256 - 200,
            "expected the playhead to wrap at the 2-beat custom loop point, not run past it"
        );
    }

    /// `AudioEngine::loop_wrapped` (via `take_loop_wrapped`) is how the
    /// GUI thread notices a loop point was crossed and sends note-offs
    /// for everything still held on every instrument — see that field's
    /// own doc comment for why the audio thread can't do that itself.
    /// Must be set exactly on a real wrap, not on ordinary forward
    /// advance.
    #[test]
    fn loop_wrapped_flag_is_set_only_when_a_wrap_actually_happens() {
        let harness = MixHarness::new(vec![]);
        harness
            .tempo_bpm_bits
            .store(120f32.to_bits(), Ordering::Relaxed);
        harness
            .loop_length_beats_bits
            .store(2.0f32.to_bits(), Ordering::Relaxed);
        harness.playing.store(true, Ordering::Relaxed);

        // Nowhere near the loop point — no wrap this block.
        harness.playhead_samples.store(1000, Ordering::Relaxed);
        harness.render_block();
        assert!(
            !harness.loop_wrapped.load(Ordering::Relaxed),
            "expected no wrap flagged when playback is nowhere near the loop point"
        );

        // 200 samples before the loop point, so this block crosses it.
        harness
            .playhead_samples
            .store(48000 - 200, Ordering::Relaxed);
        harness.render_block();
        assert!(
            harness.loop_wrapped.load(Ordering::Relaxed),
            "expected the wrap to be flagged when the playhead actually crosses the loop point"
        );
    }

    /// plans/D.Automation.md section 2: "while a parameter is under
    /// automation and the user grabs its knob directly, the manual edit
    /// should win for as long as they're interacting with it... When
    /// the user releases the knob, automation resumes driving it on the
    /// next block."
    #[test]
    fn manual_volume_drag_wins_over_automation_until_released() {
        let track = TrackHandle::new(1);
        let harness = MixHarness::new(vec![track.clone()]);
        harness
            .tempo_bpm_bits
            .store(120f32.to_bits(), Ordering::Relaxed);
        harness.playing.store(true, Ordering::Relaxed);
        harness.playhead_samples.store(0, Ordering::Relaxed);
        *harness.automation_tracks.lock_ignore_poison() =
            vec![crate::automation::PlacedAutomationTrack {
                target: Some(crate::parameters::ParameterId::PluginParam(
                    crate::parameters::ParameterOwner::TrackStrip(1),
                    0,
                )),
                clips: vec![crate::automation::PlacedAutomationClip {
                    start_beats: 0.0,
                    length_beats: 100.0,
                    points: vec![
                        crate::automation::AutomationPoint {
                            id: 1,
                            time_beats: 0.0,
                            value: 80.0,
                            tension: 0.0,
                        },
                        crate::automation::AutomationPoint {
                            id: 2,
                            time_beats: 100.0,
                            value: 80.0,
                            tension: 0.0,
                        },
                    ],
                }],
            }];

        harness.render_block();
        let automated_gain = track.output_gain();
        assert!(
            (automated_gain - 80.0 / 100.0 * crate::VOLUME_MAX).abs() < 0.01,
            "expected automation to drive the volume to 80%, got {automated_gain}"
        );

        // Simulate a manual knob drag in progress: automation must not
        // touch the parameter again until the drag ends, even though
        // its own clip still covers this position.
        track.set_volume_user_controlled(true);
        track.set_output_gain(30.0);
        harness.render_block();
        assert_eq!(track.output_gain(), 30.0, "a manual drag in progress must win over automation, not get overwritten on the very next block");

        // Released: automation resumes driving it on the next block.
        track.set_volume_user_controlled(false);
        harness.render_block();
        let resumed_gain = track.output_gain();
        assert!((resumed_gain - 80.0 / 100.0 * crate::VOLUME_MAX).abs() < 0.01, "expected automation to resume driving the volume once the drag ended, got {resumed_gain}");
    }

    /// `RoutingScratch` exists specifically so `mix_callback`'s own
    /// routing-graph/latency-compensation pre-pass never allocates on
    /// the audio thread — see its own doc comment and `plans/
    /// U.ThreadingAudioFindings.md` finding 1. Proven here the same way
    /// `effects::sidechain_tests` already proves its own sidechain
    /// lookup path doesn't allocate: a real, `#[cfg(test)]`-only
    /// counting allocator (`crate::alloc_tracking`), not just an
    /// assertion by inspection.
    ///
    /// Calls `mix_callback` directly with every one of its own scratch
    /// buffers built *once*, outside the measured calls — deliberately
    /// not going through `MixHarness::render_block`, which (correctly,
    /// for its own purpose of testing mix *behavior*, not allocation)
    /// rebuilds `a_weighting`/`k_weighting`/`oversamplers` fresh every
    /// call; this test needs the real `build_stream`'s own "build once,
    /// reuse every block" shape faithfully, for every buffer, to be a
    /// meaningful proof of zero-allocation, not just `routing_scratch`
    /// in isolation.
    ///
    /// Two routed tracks (source -> bus, both also direct-to-master) so
    /// `out_edges`/`out_gains`/the topological sort all have real,
    /// non-empty data to move on every block, not just the degenerate
    /// zero-track case. The first call is a deliberate warm-up: every
    /// scratch buffer starts empty and grows to fit on first real use
    /// — only the *second* call onward is the steady state this test
    /// is actually about.
    #[test]
    fn mix_callback_does_not_allocate_once_warmed_up() {
        let source = TrackHandle::new(0);
        source.set_instrument(Some(Box::new(ConstantInstrument)));
        source.set_input_gain(100.0);
        source.set_output_gain(100.0);
        source.set_pan(50.0);
        source.set_routes_to_master(true);

        let bus = TrackHandle::new(0);
        bus.set_input_gain(100.0);
        bus.set_output_gain(100.0);
        bus.set_pan(50.0);
        bus.set_routes_to_master(true);

        source.set_route_targets(vec![(bus.clone(), 100.0)]);

        let harness = MixHarness::new(vec![source, bus]);
        harness.playing.store(true, Ordering::Relaxed);

        let mut output = vec![0.0f32; 256 * 2];
        let mut track_scratch = Vec::new();
        let mut sidechain_scratch = Vec::new();
        let mut routing_scratch = RoutingScratch::new();
        let mut a_weighting: Vec<crate::metering::AWeighting> = (0..2)
            .map(|_| crate::metering::AWeighting::new(48000.0))
            .collect();
        let mut k_weighting: Vec<crate::metering::KWeighting> = (0..2)
            .map(|_| crate::metering::KWeighting::new(48000.0))
            .collect();
        let mut oversamplers: Vec<crate::oversampling::ChannelOversampler> = (0..2)
            .map(|_| crate::oversampling::ChannelOversampler::new(256))
            .collect();

        let mut run_one_block = || {
            mix_callback(
                &mut output,
                2,
                48000,
                &harness.playing,
                &harness.playhead_samples,
                &harness.tempo_bpm_bits,
                &harness.time_sig_num,
                &harness.time_sig_den,
                &harness.loop_length_beats_bits,
                &harness.oversampling_factor_bits,
                &harness.master_volume_bits,
                &harness.master_pan_bits,
                &harness.master_level_dbfs_bits,
                &harness.master_level_lufs_bits,
                &harness.master_level_dba_bits,
                &harness.tracks,
                &harness.master_effects,
                &mut track_scratch,
                &mut sidechain_scratch,
                &mut routing_scratch,
                &mut a_weighting,
                &mut k_weighting,
                &mut oversamplers,
                &harness.cpu_load_bits,
                &harness.automation_tracks,
                &harness.midi_automation,
                &harness.pending_seek,
                &harness.loop_wrapped,
                &harness.preview,
            );
        };

        run_one_block(); // warm-up: lets every scratch buffer grow once

        let before = crate::alloc_tracking::thread_alloc_count();
        run_one_block();
        let after = crate::alloc_tracking::thread_alloc_count();
        assert_eq!(before, after, "mix_callback should not allocate once every one of its own scratch buffers has already grown to fit");
    }

    /// A tempo change mid-note used to leave the note stuck on forever:
    /// `end_sample` was recomputed fresh every block from whatever
    /// tempo happened to be live, so a big-enough tempo *increase*
    /// mid-note could retroactively move a note's own end behind the
    /// current playhead, and the plain "does end_sample fall in this
    /// exact block" check could then never match it again. See `plans/
    /// V.LatencyTempoMidStreamChanges.md` part 2 (confirmed live before
    /// the fix, via this exact scenario).
    ///
    /// The fix (`TrackHandle::schedule_note_off`/`scheduled_off_sample`)
    /// freezes a note's own due-at sample the moment its onset actually
    /// fires, from whichever tempo was live *then* — deliberately
    /// **not** re-derived from a later tempo change, the same way a
    /// note that's already sounding doesn't retroactively change length
    /// just because the metronome sped up. This test checks both
    /// directions of that: the note must *not* release early right
    /// after the tempo change (that would mean the fix went the other,
    /// continuously-re-tracking way instead), and it must still
    /// eventually release once the playhead actually reaches its own
    /// original, frozen deadline — not stay stuck on forever either.
    #[test]
    fn tempo_change_mid_note_does_not_leave_it_stuck_on() {
        let on = Arc::new(Mutex::new(Vec::new()));
        let off = Arc::new(Mutex::new(Vec::new()));
        let track = TrackHandle::new(0);
        track.set_instrument(Some(Box::new(NoteTrackingInstrument::with_off_tracking(
            on.clone(),
            off.clone(),
        ))));
        track.set_input_gain(100.0);
        track.set_output_gain(100.0);
        track.set_pan(50.0);
        track.set_routes_to_master(true);
        // At 20bpm, 1 beat = 3s = 144_000 samples @ 48kHz -- this
        // note's own due-at, frozen the moment it triggers below.
        track.set_midi_notes(vec![PlacedMidiNote {
            note: 60,
            velocity: 100,
            start_beat: 0.0,
            length_beats: 1.0,
        }]);

        let harness = MixHarness::new(vec![track]);
        harness
            .tempo_bpm_bits
            .store(20f32.to_bits(), Ordering::Relaxed);
        harness.playing.store(true, Ordering::Relaxed);

        // Advance to sample ~99_840 (still short of the 144_000-sample
        // due-at) -- the note should already be sounding.
        for _ in 0..390 {
            harness.render_block();
        }
        assert_eq!(
            *on.lock_ignore_poison(),
            vec![60],
            "note should have started"
        );
        assert!(
            off.lock_ignore_poison().is_empty(),
            "note should still be sounding at this point, under the original tempo"
        );

        // The user drags the tempo control mid-playback: 20bpm ->
        // 300bpm. Under the old, buggy per-block recompute this note's
        // own end would now land at sample 1.0/300*60*48000 = 9_600 --
        // already *behind* the current playhead (~99_840) -- which is
        // exactly what used to leave it stuck. The frozen deadline
        // (144_000) is unaffected by this.
        harness
            .tempo_bpm_bits
            .store(300f32.to_bits(), Ordering::Relaxed);

        // A few more blocks, still well short of the frozen 144_000
        // deadline: the note must *not* have released yet.
        for _ in 0..5 {
            harness.render_block();
        }
        assert!(off.lock_ignore_poison().is_empty(), "note should not release early just because tempo changed -- its own due-at was frozen at trigger time, not re-derived from the new tempo");

        // Advance well past the original 144_000-sample deadline.
        for _ in 0..200 {
            harness.render_block();
        }
        assert_eq!(*off.lock_ignore_poison(), vec![60], "note should still release once the playhead actually reaches its own original, frozen deadline -- not stay stuck on forever");
    }

    /// A no-op `Effect` just so an `EffectSlot` can be constructed —
    /// these tests only care about `EffectControl::value`, never actual
    /// DSP.
    struct NoopEffect;
    impl crate::effects::Effect for NoopEffect {
        fn process(&mut self, _buffer: &mut [f32], _channels: usize, _sample_rate: u32) {}
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }

    /// End-to-end coverage for `ParameterId::PluginParam`'s own
    /// automation resolution (`mix_callback`'s automation-evaluation
    /// pass) — the stub this used to be (`PluginParam(..) => {}`) meant
    /// an Automation track connected to a hosted plugin's own parameter
    /// silently did nothing at all. Targets a `TrackEffect`-owned
    /// control (an effect-chain slot), the simplest of the three
    /// `ParameterOwner` shapes to fabricate directly in a test.
    #[test]
    fn plugin_param_automation_writes_into_the_targeted_effect_control() {
        let track = TrackHandle::new(1);
        let control = crate::effects::EffectControl::new(
            "Amount".to_string(),
            Arc::new(crate::atomic_value::AtomicF32::new(0.0)),
            0.0,
            200.0,
            0.0,
        );
        let slot = crate::effects::EffectSlot::new(
            "Test".to_string(),
            crate::effects::EffectSource::Ladspa {
                path: std::path::PathBuf::new(),
                index: 0,
            },
            vec![control.clone()],
            Box::new(NoopEffect),
            None,
        );
        let slot_id = slot.id;
        track.effects.slots.lock_ignore_poison().push(slot);

        let harness = MixHarness::new(vec![track]);
        harness.playing.store(true, Ordering::Relaxed);
        // A flat 50%-valued clip covering beat 0 (the playhead never
        // advances in this harness — see `starting_playback_mid_note_
        // still_triggers_it`'s own comment on why tests bump `playhead_
        // samples` by hand instead), so `song_pos_beats == 0.0` always
        // lands inside it.
        harness.automation_tracks.lock_ignore_poison().push(
            crate::automation::PlacedAutomationTrack {
                target: Some(crate::parameters::ParameterId::PluginParam(
                    crate::parameters::ParameterOwner::TrackEffect(1, slot_id),
                    0,
                )),
                clips: vec![crate::automation::PlacedAutomationClip {
                    start_beats: 0.0,
                    length_beats: 4.0,
                    points: vec![
                        crate::automation::AutomationPoint {
                            id: 1,
                            time_beats: 0.0,
                            value: 50.0,
                            tension: 0.0,
                        },
                        crate::automation::AutomationPoint {
                            id: 2,
                            time_beats: 4.0,
                            value: 50.0,
                            tension: 0.0,
                        },
                    ],
                }],
            },
        );

        harness.render_block();
        // 50% of a 0..200 range is 100 -- proves the automated percent
        // was actually scaled into the control's own native range, not
        // written as a raw 0..100 value regardless of `min`/`max`.
        assert_eq!(control.value.get(), 100.0, "automation should have scaled its 50% value into the control's own 0..200 native range and written it");

        // Now simulate the user grabbing this exact knob mid-automation
        // -- the manual edit must win for as long as the drag lasts,
        // the same guarantee `TrackVolume`/`TrackPan` already give (see
        // `EffectControl::user_controlled`'s own doc comment).
        control.set_user_controlled(true);
        control.value.set(7.0);
        harness.render_block();
        assert_eq!(control.value.get(), 7.0, "a manual edit in progress should win over automation, not get immediately overwritten on the next block");

        control.set_user_controlled(false);
        harness.render_block();
        assert_eq!(
            control.value.get(),
            100.0,
            "automation should resume driving the control once the manual edit ends"
        );
    }
}

#[cfg(test)]
mod sample_rate_selection_tests {
    use super::*;

    #[test]
    fn prefers_48khz_in_a_wide_open_range() {
        // A typical wide-open consumer/pro interface range — including
        // one shaped exactly like PipeWire/PulseAudio's own "default"
        // ALSA device (seen in practice: 1..384000Hz), which advertises
        // essentially anything regardless of what its own shared graph
        // actually runs natively (commonly 48kHz). 48kHz should win
        // over the range's own much higher top.
        assert_eq!(pick_target_sample_rate(8_000, 192_000), 48_000);
    }

    #[test]
    fn prefers_48khz_even_when_a_lower_top_is_available() {
        // Common "up to 96kHz" interface — 48kHz still wins over
        // reaching for the range's own top.
        assert_eq!(pick_target_sample_rate(8_000, 96_000), 48_000);
    }

    #[test]
    fn does_not_blindly_chase_an_absurd_reported_maximum() {
        // A range whose top (200kHz) isn't itself a standard rate at
        // all — the old behavior of just taking `max_rate` would land
        // on a number no real interface's own clock runs at; 48kHz
        // (itself inside this range) should win over both that and any
        // higher standard rate.
        assert_eq!(pick_target_sample_rate(44_100, 200_000), 48_000);
    }

    #[test]
    fn falls_back_to_max_rate_when_no_standard_rate_is_in_range() {
        // A narrow, nonstandard range with nothing from the known list
        // inside it — falls back to `max_rate` itself rather than
        // picking nothing at all.
        assert_eq!(pick_target_sample_rate(50_000, 60_000), 60_000);
    }

    #[test]
    fn common_44_1k_only_interface_still_gets_44_1k() {
        assert_eq!(pick_target_sample_rate(44_100, 44_100), 44_100);
    }

    #[test]
    fn an_interface_without_48k_or_44_1k_still_gets_its_own_highest_rate() {
        // A professional-only interface fixed to a narrow high-rate
        // range — neither of the two preferred "safe default" rates is
        // available at all, so this should still climb to the highest
        // standard rate the range actually covers, same as the old
        // always-maximize policy did for every device.
        assert_eq!(pick_target_sample_rate(88_200, 96_000), 96_000);
    }
}

/// Regression coverage for `TrackHandle::stop_all_notes` vs. `reset_
/// instrument` — the loop-wrap fix that keeps a long-tailed/evolving
/// instrument running smoothly across a seamless loop instead of
/// forcing it back to its startup DSP state every pass (see `main.rs`'s
/// own `take_loop_wrapped` handling and `AudioEngine::stop_all_notes`'s
/// doc comment).
#[cfg(test)]
mod stop_all_notes_tests {
    use super::*;

    /// Records which `Instrument` methods actually got called — the
    /// whole point of `stop_all_notes` is what it *doesn't* call
    /// (`reset`), not just what it does (`note_off`), so both need to be
    /// independently observable.
    #[derive(Default)]
    struct SpyInstrument {
        reset_calls: Arc<Mutex<u32>>,
        note_offs: Arc<Mutex<Vec<u8>>>,
    }
    impl Instrument for SpyInstrument {
        fn note_on(&mut self, _note: u8, _velocity: u8) {}
        fn note_off(&mut self, note: u8) {
            self.note_offs.lock_ignore_poison().push(note);
        }
        fn render(
            &mut self,
            _output: &mut [f32],
            _out_channels: usize,
            _sample_rate: u32,
            _gain_l: f32,
            _gain_r: f32,
            _transport: &crate::instrument::TransportInfo,
        ) {
        }
        fn reset(&mut self) {
            *self.reset_calls.lock_ignore_poison() += 1;
        }
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }

    #[test]
    fn stop_all_notes_sends_note_offs_but_never_calls_instrument_reset() {
        let track = TrackHandle::new(1);
        let reset_calls = Arc::new(Mutex::new(0u32));
        let note_offs = Arc::new(Mutex::new(Vec::new()));
        track.set_instrument(Some(Box::new(SpyInstrument {
            reset_calls: reset_calls.clone(),
            note_offs: note_offs.clone(),
        })));
        track.note_on(60, 100);
        track.note_on(64, 100);

        track.stop_all_notes();

        assert_eq!(*reset_calls.lock_ignore_poison(), 0, "stop_all_notes must never call Instrument::reset — that's reset_instrument's job, used only by an explicit Stop");
        let mut offs = note_offs.lock_ignore_poison().clone();
        offs.sort_unstable();
        assert_eq!(
            offs,
            vec![60, 64],
            "stop_all_notes must send a note_off for every note that was actually held"
        );
    }

    #[test]
    fn reset_instrument_still_calls_instrument_reset_for_an_explicit_stop() {
        let track = TrackHandle::new(1);
        let reset_calls = Arc::new(Mutex::new(0u32));
        let note_offs = Arc::new(Mutex::new(Vec::new()));
        track.set_instrument(Some(Box::new(SpyInstrument {
            reset_calls: reset_calls.clone(),
            note_offs: note_offs.clone(),
        })));
        track.note_on(60, 100);

        track.reset_instrument();

        assert_eq!(
            *reset_calls.lock_ignore_poison(),
            1,
            "an explicit Stop must still get the harder full-DSP reset"
        );
        assert_eq!(*note_offs.lock_ignore_poison(), vec![60]);
    }
}
