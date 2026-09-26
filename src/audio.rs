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

/// A large file's preview, decoded and resampled to the device rate on a
/// streamer thread (`sample_preview.rs`) while the audio thread plays it
/// back: a single-producer single-consumer ring of interleaved stereo
/// samples plus two flags. `finished` means the producer pushed its last
/// sample (drain what's left, then stop); `cancelled` means stop *now*,
/// whatever is still in the ring -- the Browser cursor moved on. The
/// consumer side touches only atomics and its own `head`.
pub struct PreviewStream {
    ring: rt_handoff::SpscRing,
    finished: AtomicBool,
    cancelled: AtomicBool,
}

impl PreviewStream {
    /// `capacity` in samples (frames x 2); one slot stays empty to tell
    /// full from empty.
    pub fn new(capacity: usize) -> Self {
        Self {
            ring: rt_handoff::SpscRing::new(capacity),
            finished: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
        }
    }

    /// Producer: appends as much of `samples` as fits and returns how many
    /// it took; the caller waits (checking `is_cancelled`) and retries
    /// with the rest.
    pub fn push(&self, samples: &[f32]) -> usize {
        self.ring.push(samples)
    }

    /// Consumer: moves up to `out.len()` samples into `out`, returning how
    /// many were available.
    fn pop(&self, out: &mut [f32]) -> usize {
        self.ring.pop(out)
    }

    /// Samples queued but not yet played.
    pub fn queued(&self) -> usize {
        self.ring.queued()
    }

    /// Producer: no more samples are coming.
    pub fn finish(&self) {
        self.finished.store(true, Ordering::Release);
    }

    /// Either side: stop this preview at once (the cursor moved on).
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    pub fn is_finished(&self) -> bool {
        self.finished.load(Ordering::Acquire)
    }
}

/// What the preview voice is playing: a whole decoded file, or a
/// `PreviewStream` being filled as it plays. Exactly one at a time --
/// starting either kind replaces the other, which is the whole
/// "never collide" rule between the cached and the streamed preview.
#[derive(Clone)]
enum PreviewSource {
    Buffer(Arc<AudioBuffer>),
    Stream(Arc<PreviewStream>),
}

/// The Browser's one-shot sample-audition voice, independent of the
/// song's tracks and transport. The GUI publishes `source` and sets
/// `playing_generation`.
pub struct PreviewPlayer {
    /// The source, tagged with the generation it was published under.
    source: Published<(u64, Option<PreviewSource>)>,
    /// The generation that should play (the latest published one), or
    /// `PREVIEW_STOPPED`. The audio thread plays its installed source only
    /// while this names it, so it plays nothing until it has installed
    /// the latest one, and it stops a finished source by compare-exchange
    /// from that source's generation: a newer source published meanwhile
    /// is never stopped by the old one finishing.
    playing_generation: AtomicU64,
    /// Reset by the audio thread whenever it installs a new source.
    position_frames: AtomicU64,
}

/// `PreviewPlayer::playing_generation` with nothing to play; generations
/// count up from 1.
const PREVIEW_STOPPED: u64 = 0;

impl PreviewPlayer {
    fn new() -> Self {
        Self {
            source: Published::new((0, None)),
            playing_generation: AtomicU64::new(PREVIEW_STOPPED),
            position_frames: AtomicU64::new(0),
        }
    }

    /// GUI, once per frame: see `Published::collect_retired`.
    fn collect_retired(&self) {
        self.source.collect_retired();
    }

    /// Starts `buffer` from the top, replacing any current preview
    /// (a running stream is cancelled so its producer stops too).
    fn play(&self, buffer: Arc<AudioBuffer>) {
        self.replace_source(Some(PreviewSource::Buffer(buffer)));
    }

    /// Plays `stream` as it fills, replacing any current preview.
    fn play_stream(&self, stream: Arc<PreviewStream>) {
        self.replace_source(Some(PreviewSource::Stream(stream)));
    }

    fn replace_source(&self, next: Option<PreviewSource>) {
        let playing = next.is_some();
        self.source.edit(|(generation, source)| {
            if let Some(PreviewSource::Stream(old)) = source.as_ref() {
                old.cancel();
            }
            *generation += 1;
            self.playing_generation.store(
                if playing {
                    *generation
                } else {
                    PREVIEW_STOPPED
                },
                Ordering::Release,
            );
            *source = next;
        });
    }

    /// Audio thread: stops the source published as `generation`, unless a
    /// newer one replaced it since.
    fn finish(&self, generation: u64) {
        let _ = self.playing_generation.compare_exchange(
            generation,
            PREVIEW_STOPPED,
            Ordering::AcqRel,
            Ordering::Relaxed,
        );
    }

    /// Audio-thread side: adds the next block of the preview into `output`
    /// and stops once the source is exhausted. Extra channels beyond
    /// stereo get the L/R average.
    fn process_into(&self, output: &mut [f32], channels: usize) {
        if self.source.refresh() {
            self.position_frames.store(0, Ordering::Relaxed);
        }
        if channels == 0 {
            return;
        }
        let Some(guard) = self.source.current() else {
            return;
        };
        let (generation, source) = &**guard;
        if *generation != self.playing_generation.load(Ordering::Acquire) {
            return;
        }
        let frame_count = output.len() / channels;
        let mut finished = false;
        match source.as_ref() {
            None => finished = true,
            Some(PreviewSource::Buffer(buffer)) => {
                let mut pos = self.position_frames.load(Ordering::Relaxed) as usize;
                for frame in 0..frame_count {
                    if pos >= buffer.frames {
                        finished = true;
                        break;
                    }
                    let (l, r) = (buffer.samples[pos * 2], buffer.samples[pos * 2 + 1]);
                    mix_preview_frame(output, channels, frame, l, r);
                    pos += 1;
                }
                self.position_frames.store(pos as u64, Ordering::Relaxed);
            }
            Some(PreviewSource::Stream(stream)) => {
                if stream.is_cancelled() {
                    finished = true;
                } else {
                    // Whatever the streamer has managed to push so far; a
                    // short read before `finish` is a momentary underrun,
                    // the rest of the block stays silent.
                    let mut pair = [0.0f32; 2];
                    let mut frames_read = 0;
                    for frame in 0..frame_count {
                        if stream.pop(&mut pair) < 2 {
                            break;
                        }
                        mix_preview_frame(output, channels, frame, pair[0], pair[1]);
                        frames_read += 1;
                    }
                    if frames_read < frame_count && stream.is_finished() && stream.queued() < 2 {
                        finished = true;
                    }
                    self.position_frames
                        .fetch_add(frames_read as u64, Ordering::Relaxed);
                }
            }
        }
        if finished {
            self.finish(*generation);
        }
    }
}

#[cfg(test)]
mod preview_player_tests {
    use super::*;

    fn buffer(frames: usize, value: f32) -> Arc<AudioBuffer> {
        Arc::new(AudioBuffer {
            samples: vec![value; frames * 2],
            frames,
        })
    }

    fn render(player: &PreviewPlayer) -> Vec<f32> {
        let mut out = vec![0.0f32; 64 * 2];
        player.process_into(&mut out, 2);
        out
    }

    /// The old source finishing after a new one was published (between
    /// the audio thread's generation check and its stop) leaves the new
    /// one playing.
    #[test]
    fn a_finishing_source_never_stops_its_replacement() {
        let player = PreviewPlayer::new();
        player.play(buffer(64, 0.25));
        assert_eq!(render(&player)[0], 0.25);
        let (old_generation, _) = **player.source.current().unwrap();

        player.play(buffer(1_000, 0.5));
        player.finish(old_generation);
        assert_eq!(render(&player)[0], 0.5, "the new preview still plays");

        let (generation, _) = **player.source.current().unwrap();
        player.finish(generation);
        assert_eq!(render(&player)[0], 0.0, "its own finish stops it");
    }

    #[test]
    fn a_preview_stops_once_played_through() {
        let player = PreviewPlayer::new();
        player.play(buffer(100, 0.25));
        assert_eq!(render(&player)[127], 0.25);
        let second = render(&player);
        assert_eq!(second[2 * 35], 0.25);
        assert_eq!(second[2 * 36], 0.0, "past the end");
        assert!(render(&player).iter().all(|&s| s == 0.0), "stopped");
    }
}

/// Adds one preview frame into `output` at `frame`: L/R, and the L/R
/// average on every channel past the second.
#[inline]
fn mix_preview_frame(output: &mut [f32], channels: usize, frame: usize, l: f32, r: f32) {
    let base = frame * channels;
    output[base] += l;
    if channels >= 2 {
        output[base + 1] += r;
    }
    for sample in output[base + 2.min(channels)..base + channels].iter_mut() {
        *sample += (l + r) * 0.5;
    }
}

/// The accented-downbeat and regular-beat click frequencies, and the
/// click's own total length. No single spec exists for "what a metronome
/// click sounds like" -- researched rather than guessed: a plain fast-
/// attack/exponential-decay sine burst is the most common simple shape
/// software metronomes actually use (what separates a "click" from a
/// "beep" is almost entirely the decay time, not the waveform), with the
/// downbeat's own pitch noticeably higher (roughly 1.25-1.5x) rather
/// than a specific musical interval.
const METRONOME_ACCENT_HZ: f32 = 1200.0;
const METRONOME_REGULAR_HZ: f32 = 800.0;
const METRONOME_CLICK_SECONDS: f32 = 0.02;
/// Peak linear gain of a click, mixed straight onto the master bus
/// alongside every track (see `mix_callback`'s own "Mixed in first"
/// comment on `PreviewPlayer` for the identical pattern) -- audible
/// over a normal mix without dominating it. Not user-adjustable yet.
const METRONOME_GAIN: f32 = 0.35;

/// The master bus's own metronome click generator: a one-shot fast-
/// attack/exponential-decay sine burst, retriggered on every beat
/// boundary while playing (`mix_callback`'s per-block beat scan) or
/// during a pre-roll count-in (`AudioEngine::start_count_in`). Only
/// tracks "how much of the current click is still ringing" -- unlike a
/// sustained MIDI note, a click has nothing to catch up *to* across a
/// block boundary or a seek, so no other cross-block state is needed:
/// each beat's own trigger sample position is a fixed point in time that
/// an ordinary forward-playing per-block scan visits at most once.
struct Metronome {
    remaining: usize,
    total: usize,
    freq_hz: f32,
    phase: f32,
}

impl Metronome {
    fn new() -> Self {
        Self {
            remaining: 0,
            total: 0,
            freq_hz: METRONOME_REGULAR_HZ,
            phase: 0.0,
        }
    }

    /// Starts a fresh click, discarding whatever's left of any previous
    /// one -- moot at any real tempo/buffer size (a click is always far
    /// shorter than the shortest realistic beat), but correct regardless
    /// of how it's called.
    fn trigger(&mut self, accent: bool, sample_rate: u32) {
        self.total = ((METRONOME_CLICK_SECONDS * sample_rate as f32) as usize).max(1);
        self.remaining = self.total;
        self.freq_hz = if accent {
            METRONOME_ACCENT_HZ
        } else {
            METRONOME_REGULAR_HZ
        };
        self.phase = 0.0;
    }

    /// One more sample of whatever's currently ringing (0.0 once the
    /// click has finished), with its own exponential decay applied.
    fn next_sample(&mut self, sample_rate: u32) -> f32 {
        if self.remaining == 0 {
            return 0.0;
        }
        let pos = self.total - self.remaining;
        // Decays to roughly -60dB by the click's own end (exp(-6.9) ~
        // 1e-3): audibly gone, not an abrupt cutoff.
        let decay = (-6.9 * pos as f32 / self.total.max(1) as f32).exp();
        let sample = self.phase.sin() * decay * METRONOME_GAIN;
        self.phase += std::f32::consts::TAU * self.freq_hz / sample_rate.max(1) as f32;
        self.remaining -= 1;
        sample
    }
}

/// A piano-roll note as the audio thread sees it (absolute song beats).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlacedMidiNote {
    pub note: u8,
    pub start_beat: f32,
    pub length_beats: f32,
    pub velocity: u8,
}

/// One placed sample clip as the audio thread sees it. Triggers the
/// track's bundled Sampler at a fixed note (`SAMPLE_CLIP_TRIGGER_NOTE`);
/// the extra fields drive the Sampler's "Start Offset" so playback can
/// begin partway into the sample (a trimmed clip, or a transport
/// start/seek inside the clip's span).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlacedSampleNote {
    pub start_beat: f32,
    pub length_beats: f32,
    /// Where inside the sample this instance's window starts
    /// (`SampleClipInstance::trim_start`).
    pub trim_start_beats: f32,
    /// The library sample's full length in beats, to normalize an
    /// offset into the 0..1 "Start Offset" fraction.
    pub natural_length_beats: f32,
}

/// A placed note or clip's span in song beats, for `SortedNotes`.
pub trait NoteSpan {
    fn start_beat(&self) -> f32;
    fn length_beats(&self) -> f32;
    /// In `f64`, as `schedule_segment` computes the note-off sample.
    fn end_beat(&self) -> f64 {
        self.start_beat() as f64 + self.length_beats() as f64
    }
}

impl NoteSpan for PlacedMidiNote {
    fn start_beat(&self) -> f32 {
        self.start_beat
    }
    fn length_beats(&self) -> f32 {
        self.length_beats
    }
}

impl NoteSpan for PlacedSampleNote {
    fn start_beat(&self) -> f32 {
        self.start_beat
    }
    fn length_beats(&self) -> f32 {
        self.length_beats
    }
}

/// A track's placed notes as published to the audio thread: sorted by
/// start (stable, so notes starting together keep the GUI's order), plus
/// each prefix's latest end, so a block binary-searches the few notes that
/// can start or still sound in it (`in_segment`) instead of scanning the
/// whole song. Built on the GUI thread.
#[derive(Clone, Debug, PartialEq)]
pub struct SortedNotes<N> {
    notes: Vec<N>,
    /// `max_end_beats[i]`: the latest `end_beat` among `notes[..=i]`.
    max_end_beats: Vec<f64>,
}

impl<N: NoteSpan> SortedNotes<N> {
    pub fn new(mut notes: Vec<N>) -> Self {
        notes.sort_by(|a, b| a.start_beat().total_cmp(&b.start_beat()));
        let mut latest = f64::NEG_INFINITY;
        let max_end_beats = notes
            .iter()
            .map(|n| {
                latest = latest.max(n.end_beat());
                latest
            })
            .collect();
        Self {
            notes,
            max_end_beats,
        }
    }

    #[cfg(test)]
    pub fn notes(&self) -> &[N] {
        &self.notes
    }

    /// A slice holding every note that can start in `[seg_start, seg_end)`
    /// or still sound at `seg_start` (samples, at `tempo`/`sr`), plus some
    /// that do neither, which the caller's own checks skip. Since
    /// `beats_to_sample` is monotonic, a note before the slice ends before
    /// `seg_start` (so it neither starts in the segment nor spans it), and
    /// one after it starts at or past `seg_end`.
    fn in_segment(&self, seg_start: i64, seg_end: i64, tempo: f64, sr: f64) -> &[N] {
        let lo = self
            .max_end_beats
            .partition_point(|&end| beats_to_sample(end, tempo, sr) < seg_start);
        let hi = self
            .notes
            .partition_point(|n| beats_to_sample(n.start_beat() as f64, tempo, sr) < seg_end);
        self.notes.get(lo..hi).unwrap_or(&[])
    }
}

/// The fixed note every sample clip triggers at: the Sampler's root
/// note (C5/72), so its pitch shift is a no-op.
const SAMPLE_CLIP_TRIGGER_NOTE: u8 = 72;

/// Per-track state shared between the GUI and the audio callback. Live
/// scalars are atomics; lists sit behind a `Mutex` the callback only
/// ever `try_lock`s (a miss skips that data for one block).
pub struct TrackHandle {
    /// Same `u64` as the GUI-side `Track::id`; lets the audio thread
    /// resolve a `ParameterOwner::TrackStrip(id)` target to this handle.
    id: u64,
    input_gain_bits: AtomicU32,
    /// Built-in Volume/Pan, shaped like a hosted plugin's parameter so
    /// automation addresses them uniformly (`ParameterOwner::TrackStrip`,
    /// index 0 = Volume, 1 = Pan) with the same manual-drag-wins gate.
    pub volume_control: crate::effects::EffectControl,
    pub pan_control: crate::effects::EffectControl,
    muted: AtomicBool,
    /// Piano-roll notes, republished by the GUI whenever they change.
    pub midi_notes: Published<SortedNotes<PlacedMidiNote>>,
    /// Placed sample clips (Sample and Recording tracks only; empty
    /// elsewhere).
    pub sample_notes: Published<SortedNotes<PlacedSampleNote>>,
    /// The instrument in this track's slot. Only the audio thread (and
    /// rare main-thread operations) lock this; live events go through
    /// `live_events`.
    instrument: AudioMutex<Option<Box<dyn Instrument>>>,
    /// Which of the 128 notes is sounding — lit up in the piano roll.
    active_notes: [AtomicBool; 128],
    /// Per pitch: the absolute sample at which the currently-sounding
    /// scheduled note gets its note-off, frozen at onset time from the
    /// tempo live then. Recomputing it each block from the current tempo
    /// let a tempo change move the deadline behind the playhead and
    /// leave the note stuck on. `i64::MAX` = nothing scheduled.
    scheduled_off_sample: [AtomicI64; 128],
    /// The last `AudioEngine::reset_generation` this track's instrument was
    /// reset for (`apply_reset`). Written by whoever holds `instrument` for
    /// the reset: the audio thread, or `reset_offline` at shutdown.
    reset_applied: AtomicU64,
    /// Insert-effect chain, run on this track's signal plus anything
    /// routed in.
    pub effects: EffectChain,
    /// Other tracks this one feeds, each with a 0..100 gain — the routing
    /// graph `mix_callback` topologically sorts every block.
    route_targets: Published<Vec<(Arc<TrackHandle>, f32)>>,
    /// Whether the signal also goes straight to master (a track can do
    /// both).
    routes_to_master: AtomicBool,
    /// Gain (0..100) on the direct-to-master connection.
    master_gain_bits: AtomicU32,
    /// Sum of everything routed into this track this block, cleared at
    /// the start of each callback. Audio thread only; a `Mutex` just to
    /// keep `TrackHandle: Send + Sync`.
    received_input: Mutex<Vec<f32>>,
    /// This track's latest block, post-effects and *pre-fader*, for other
    /// tracks' sidechain-aware effects to read. Pre-fader on purpose: a
    /// sidechain feed track is conventionally pulled to zero on its fader.
    /// Audio thread only.
    sidechain_tap: Mutex<Vec<f32>>,
    /// Post-fader peak level in dBFS from the latest block, split by
    /// channel: the mixer paints these behind the Pan (left) and Gain
    /// (right) knobs respectively, so a genuinely stereo signal reads as
    /// two independent meters instead of one combined one. Mono output
    /// devices (`out_channels < 2` in `mix_callback`) publish the same
    /// combined reading to both.
    level_l_dbfs_bits: AtomicU32,
    level_r_dbfs_bits: AtomicU32,
    /// Plugin-delay-compensation delay lines, sized once to
    /// `MAX_COMPENSATION_SAMPLES` (resizing on the audio thread would
    /// allocate). See `mix_callback`'s pre-pass. Audio thread only.
    compensation_delay_l: Mutex<delay_line::DelayLine>,
    compensation_delay_r: Mutex<delay_line::DelayLine>,
    /// The instrument's highest per-block CPU load since the GUI last took
    /// it, as a percentage of the block's real-time budget.
    instrument_cpu_load: AtomicF32,
    /// Whether the instrument implements a native GUI, cached after the
    /// first check: a transient `try_lock` miss used to read as "no GUI"
    /// and hide an embedded window for a frame.
    gui_supported_cache: std::sync::OnceLock<bool>,
    /// The instrument's main-thread half (`plugin_gui::NativeGui`; a CLAP
    /// `ClapMainThread` or a VST3 `Vst3Gui`), behind its own mutex so GUI
    /// upkeep and state saves never contend with `process()`. Replaced
    /// together with `instrument` by `set_instrument`.
    native_gui: Mutex<Option<Box<dyn crate::plugin_gui::NativeGui>>>,
    /// Live note/controller events from the MIDI thread and the GUI,
    /// drained by the audio thread while it holds `instrument` — see
    /// `live_events`. Nothing outside the callback locks `instrument`
    /// for a live event any more.
    live_events: crate::live_events::LiveEventQueue,
    /// The current instrument's lock-free GUI readouts (Sampler
    /// playhead). Replaced only by `set_instrument`; the audio thread
    /// never touches this mutex.
    readouts: Mutex<Arc<crate::plugin_readouts::PluginReadouts>>,
    /// The instrument's latency in samples, which the audio thread reads
    /// for delay compensation without any lock. Set before a new
    /// instrument is published (`set_instrument`) and refreshed through the
    /// main-thread half (`refresh_instrument_latency`).
    instrument_latency: AtomicU32,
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
    /// This track's bound external input (Recording tracks only, `plans/
    /// 20260919.AudioInput.md`), if connected. Published on
    /// connect/disconnect; `input_capture` reads the GUI's copy.
    input: Published<Option<Arc<dyn crate::audio_input::InputCapture>>>,
    /// The last clip-bound automation value sent to the instrument per MIDI
    /// controller (`controller_slot`), `CONTROLLER_UNSENT` when the next
    /// evaluation must send. Audio thread only, besides `set_instrument`
    /// forgetting them under the instrument lock.
    sent_controllers: [AtomicU16; CONTROLLER_SLOTS],
    /// Per controller slot (as `sent_controllers`), the
    /// `automation_override` epoch a live CC/pitch bend last arrived in:
    /// the clip-bound lane on that controller stays silent for the rest of
    /// that pass, so a hardware knob the user turned keeps its value.
    controller_override: [AtomicU64; CONTROLLER_SLOTS],
}

/// CC 0..127, then pitch bend.
const CONTROLLER_SLOTS: usize = 129;
/// Outside every CC (0..127) and pitch-bend (0..16383) value.
const CONTROLLER_UNSENT: u16 = u16::MAX;

/// `sent_controllers`'s index and the wire value for one clip-bound
/// automation target at `value_percent` (0..100). 0..100% maps to CC
/// 0..127; pitch bend centers 50% on 8192 so a fresh flat clip (0%) doesn't
/// yank pitch to the floor.
fn controller_slot(
    target: crate::piano_roll::MidiAutomationTarget,
    value_percent: f32,
) -> (usize, u16) {
    let cc_value = || (value_percent / 100.0 * 127.0).round().clamp(0.0, 127.0) as u16;
    match target {
        crate::piano_roll::MidiAutomationTarget::Cc(cc) => ((cc & 0x7f) as usize, cc_value()),
        crate::piano_roll::MidiAutomationTarget::ModWheel => (1, cc_value()),
        crate::piano_roll::MidiAutomationTarget::PitchBend => (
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
        drop(self.native_gui.lock_ignore_poison().take());
    }
}

/// Headroom for plugin latency (a linear-phase EQ runs to a few
/// thousand samples); beyond it compensation reads clamp, not crash.
const MAX_COMPENSATION_SAMPLES: usize = 65_536;

/// `pending_seek`'s "no seek pending"; a real target is always below it.
const NO_SEEK: u64 = u64::MAX;

impl TrackHandle {
    pub fn new(id: u64) -> Arc<Self> {
        Arc::new(Self {
            id,
            input_gain_bits: AtomicU32::new(100f32.to_bits()),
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
            muted: AtomicBool::new(false),
            midi_notes: Published::new(SortedNotes::new(Vec::new())),
            sample_notes: Published::new(SortedNotes::new(Vec::new())),
            instrument: AudioMutex::new(None),
            active_notes: std::array::from_fn(|_| AtomicBool::new(false)),
            scheduled_off_sample: std::array::from_fn(|_| AtomicI64::new(i64::MAX)),
            reset_applied: AtomicU64::new(0),
            effects: EffectChain::new(),
            route_targets: Published::new(Vec::new()),
            routes_to_master: AtomicBool::new(true),
            master_gain_bits: AtomicU32::new(100f32.to_bits()),
            // Stereo at `MAX_BLOCK_FRAMES`, so neither grows on the audio
            // thread; a device with more than two output channels grows
            // them once.
            received_input: Mutex::new(Vec::with_capacity(crate::effects::MAX_BLOCK_FRAMES * 2)),
            sidechain_tap: Mutex::new(Vec::with_capacity(crate::effects::MAX_BLOCK_FRAMES * 2)),
            level_l_dbfs_bits: AtomicU32::new(f32::NEG_INFINITY.to_bits()),
            level_r_dbfs_bits: AtomicU32::new(f32::NEG_INFINITY.to_bits()),
            compensation_delay_l: Mutex::new(delay_line::DelayLine::new(
                MAX_COMPENSATION_SAMPLES + 8,
            )),
            compensation_delay_r: Mutex::new(delay_line::DelayLine::new(
                MAX_COMPENSATION_SAMPLES + 8,
            )),
            instrument_cpu_load: AtomicF32::new(0.0),
            gui_supported_cache: std::sync::OnceLock::new(),
            native_gui: Mutex::new(None),
            live_events: crate::live_events::LiveEventQueue::new(),
            readouts: Mutex::new(Arc::new(Default::default())),
            instrument_latency: AtomicU32::new(0),
            instrument_preset_load_supported: AtomicBool::new(false),
            last_gain_l_bits: AtomicU32::new(f32::NAN.to_bits()),
            last_gain_r_bits: AtomicU32::new(f32::NAN.to_bits()),
            input: Published::new(None),
            sent_controllers: std::array::from_fn(|_| AtomicU16::new(CONTROLLER_UNSENT)),
            controller_override: std::array::from_fn(|_| {
                AtomicU64::new(crate::automation_override::NOT_OVERRIDDEN)
            }),
        })
    }

    /// Makes the next clip-bound automation evaluation re-send every
    /// controller: after a seek, a loop wrap, a reset or a new instrument,
    /// the instrument's controller state can no longer be assumed.
    fn forget_sent_controllers(&self) {
        for cell in &self.sent_controllers {
            cell.store(CONTROLLER_UNSENT, Ordering::Relaxed);
        }
    }

    /// GUI-side: binds (or clears, with `None`) this track's external
    /// input. Dropping the last handle to a capture joins its thread (up
    /// to one blocking read); that last handle always goes on the GUI
    /// thread (the published copy here, or `collect_retired`), never on
    /// the audio thread.
    pub fn set_input(&self, capture: Option<Arc<dyn crate::audio_input::InputCapture>>) {
        self.input.publish(capture);
    }

    /// A clone of the current binding, for the GUI's own meter/status
    /// reads (the GUI's published copy; the audio thread has its own).
    pub fn input_capture(&self) -> Option<Arc<dyn crate::audio_input::InputCapture>> {
        self.input.with_published(|input| input.clone())
    }

    /// Audio thread, at block start: installs whatever the GUI published
    /// since the last block (notes, routes, input).
    fn refresh_published(&self) {
        self.midi_notes.refresh();
        self.sample_notes.refresh();
        self.route_targets.refresh();
        self.input.refresh();
    }

    /// GUI, once per frame: drops the values the audio thread replaced.
    pub fn collect_retired(&self) {
        self.midi_notes.collect_retired();
        self.sample_notes.collect_retired();
        self.route_targets.collect_retired();
        self.input.collect_retired();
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
    fn schedule_note_off(&self, note: u8, due_at_sample: i64) {
        if let Some(cell) = self.scheduled_off_sample.get(note as usize) {
            cell.store(due_at_sample, Ordering::Relaxed);
        }
    }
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
        store_f32(&self.input_gain_bits, v);
    }
    pub fn set_output_gain(&self, v: f32) {
        self.volume_control.value.set(v);
    }
    pub fn set_pan(&self, v: f32) {
        self.pan_control.value.set(v);
    }

    /// Set for the duration of a Volume knob drag; automation skips the
    /// parameter while set.
    pub fn set_volume_user_controlled(&self, v: bool) {
        self.volume_control.set_user_controlled(v);
    }
    /// Same idea as `set_volume_user_controlled`, for the Pan knob.
    pub fn set_pan_user_controlled(&self, v: bool) {
        self.pan_control.set_user_controlled(v);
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

    /// Replaces the set of tracks this one feeds (each with a 0..100 gain).
    pub fn set_route_targets(&self, targets: Vec<(Arc<TrackHandle>, f32)>) {
        let same = |a: &Vec<(Arc<TrackHandle>, f32)>, b: &Vec<(Arc<TrackHandle>, f32)>| {
            a.len() == b.len()
                && a.iter()
                    .zip(b.iter())
                    .all(|(x, y)| Arc::ptr_eq(&x.0, &y.0) && x.1 == y.1)
        };
        self.route_targets.publish_if_changed(targets, same);
    }

    pub fn set_routes_to_master(&self, v: bool) {
        self.routes_to_master.store(v, Ordering::Relaxed);
    }

    /// Gain (0..100) on the direct-to-master connection.
    pub fn set_master_gain(&self, v: f32) {
        store_f32(&self.master_gain_bits, v);
    }

    /// Called every GUI frame; publishes only when the list changed.
    pub fn set_midi_notes(&self, notes: Vec<PlacedMidiNote>) {
        self.midi_notes
            .publish_if_changed(SortedNotes::new(notes), |a, b| a.notes == b.notes);
    }

    pub fn set_sample_notes(&self, notes: Vec<PlacedSampleNote>) {
        self.sample_notes
            .publish_if_changed(SortedNotes::new(notes), |a, b| a.notes == b.notes);
    }

    /// The only place `instrument`/`native_gui` are replaced. The new
    /// instrument's main-thread half moves into `native_gui` before the
    /// instrument itself becomes visible to the audio thread; the old
    /// halves are dropped last, outside both locks, and whichever goes
    /// last destroys the plugin (`clap_host::ClapPluginCore`).
    pub fn set_instrument(&self, mut instrument: Option<Box<dyn Instrument>>) {
        let mut native_gui: Option<Box<dyn crate::plugin_gui::NativeGui>> = None;
        let mut latency = 0;
        let mut readouts: Arc<crate::plugin_readouts::PluginReadouts> =
            Arc::new(Default::default());
        let mut preset_load_supported = false;
        if let Some(instrument) = instrument.as_mut() {
            let any = instrument.as_any_mut();
            if let Some(clap_instrument) = any.downcast_mut::<crate::clap_host::ClapInstrument>() {
                native_gui = clap_instrument
                    .take_main_thread()
                    .map(|main| main as Box<dyn crate::plugin_gui::NativeGui>);
                readouts = clap_instrument.readouts();
                preset_load_supported = clap_instrument.preset_load_supported();
            } else if let Some(vst3_instrument) =
                any.downcast_mut::<crate::vst3_host::Vst3Instrument>()
            {
                native_gui = vst3_instrument
                    .take_gui_state()
                    .map(|gui| gui as Box<dyn crate::plugin_gui::NativeGui>);
            }
            if let Some(gui) = native_gui.as_mut() {
                latency = gui.query_latency();
            }
        }
        // Before the instrument is published, so compensation never sees it
        // with the old instrument's latency for longer than one block.
        self.instrument_latency.store(latency, Ordering::Relaxed);
        let old_gui = std::mem::replace(&mut *self.native_gui.lock_ignore_poison(), native_gui);
        let old_instrument = {
            let mut guard = self.instrument.lock_structural();
            // Holding `instrument`, this thread is the queue's consumer —
            // stale live events must not reach the new instrument.
            self.live_events.discard_all();
            // Under the lock, so no block sends to the new instrument
            // believing it already has the old one's controller values.
            self.forget_sent_controllers();
            std::mem::replace(&mut *guard, instrument)
        };
        *self.readouts.lock_ignore_poison() = readouts;
        self.instrument_preset_load_supported
            .store(preset_load_supported, Ordering::Relaxed);
        drop(old_gui);
        drop(old_instrument);
    }

    /// The Sampler's playhead as of the last rendered block, `None` when
    /// no voice is active — lock-free (see `plugin_readouts`).
    pub fn sampler_playhead(&self) -> Option<f32> {
        self.readouts.lock_ignore_poison().sampler_playhead()
    }

    /// Slim Luthier's voices and CPU budget as of the last rendered
    /// block; `None` for any other instrument — lock-free (see
    /// `plugin_readouts`).
    pub fn luthier_readouts(&self) -> Option<crate::plugin_readouts::LuthierReadout> {
        self.readouts.lock_ignore_poison().luthier()
    }

    /// See `instrument_preset_load_supported`.
    pub fn instrument_preset_load_supported(&self) -> bool {
        self.instrument_preset_load_supported
            .load(Ordering::Relaxed)
    }

    /// The instrument's `clap.note-name` entries, cached on its
    /// main-thread half (`ClapMainThread::note_names`); never touches
    /// `instrument`.
    pub fn note_names_cached(&self) -> Vec<crate::clap_host::ClapNoteNameEntry> {
        self.with_clap_main_thread(|main| main.note_names())
            .unwrap_or_default()
    }

    /// The instrument's latency as the audio thread reads it.
    pub fn instrument_latency(&self) -> u32 {
        self.instrument_latency.load(Ordering::Relaxed)
    }

    /// Main thread, once per frame: see `NativeGui::latency_if_due`.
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
        if let Some(latency) = self.with_native_gui_mut(|gui| gui.query_latency()) {
            self.instrument_latency.store(latency, Ordering::Relaxed);
        }
        ok
    }

    pub fn refresh_instrument_latency(&self) {
        if let Some(latency) = self
            .with_native_gui_mut(|gui| gui.latency_if_due())
            .flatten()
        {
            self.instrument_latency.store(latency, Ordering::Relaxed);
        }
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

    /// Audio thread, for a track not rendered this block: see
    /// `Instrument::deliver_requested_params`. A busy lock retries next
    /// block.
    fn deliver_requested_params(&self) {
        if let Ok(mut slot) = self.instrument.try_lock_audio() {
            if let Some(instrument) = slot.as_mut() {
                instrument.deliver_requested_params();
            }
        }
        self.effects.deliver_requested_params();
    }

    /// Hands every queued live event to `instrument`, each at the offset
    /// `timing` gives its arrival time (a fixed one-block delay, see
    /// `LiveTiming`) — the audio thread's own per-block step, also used by
    /// `render_for_test`.
    fn drain_live_events(
        &self,
        instrument: &mut dyn Instrument,
        timing: &crate::live_events::LiveTiming,
    ) {
        use crate::live_events::LiveEvent;
        while let Some((event, t_ns)) = self.live_events.pop_timed() {
            let offset = timing.offset(t_ns);
            match event {
                LiveEvent::NoteOn { note, velocity } => {
                    instrument.note_on_at(note, velocity, offset)
                }
                LiveEvent::NoteOff { note } => instrument.note_off_at(note, offset),
                // The producer already latched `controller_override`, so the
                // clip-bound lane stays quiet for the rest of the pass;
                // forgetting its last send makes it re-assert once that ends.
                LiveEvent::PitchBend(value) => {
                    instrument.pitch_bend_at(value, offset);
                    self.sent_controllers[CONTROLLER_SLOTS - 1]
                        .store(CONTROLLER_UNSENT, Ordering::Relaxed);
                }
                LiveEvent::ControlChange { cc, value } => {
                    instrument.control_change_at(cc, value, offset);
                    self.sent_controllers[(cc & 0x7f) as usize]
                        .store(CONTROLLER_UNSENT, Ordering::Relaxed);
                }
            }
        }
    }

    /// A live pitch wheel from `midi::handle_midi_message`. Takes pitch
    /// bend over from clip-bound automation for the rest of the pass.
    pub fn pitch_bend(&self, value_14bit: u16) {
        self.controller_override[CONTROLLER_SLOTS - 1]
            .store(crate::automation_override::current(), Ordering::Relaxed);
        self.live_events
            .push(crate::live_events::LiveEvent::PitchBend(value_14bit));
    }

    /// A live MIDI CC from a hardware controller (`midi::handle_midi_message`).
    /// Takes CC `cc` over from clip-bound automation for the rest of the
    /// pass.
    pub fn control_change(&self, cc: u8, value: u8) {
        self.controller_override[(cc & 0x7f) as usize]
            .store(crate::automation_override::current(), Ordering::Relaxed);
        self.live_events
            .push(crate::live_events::LiveEvent::ControlChange { cc, value });
    }

    /// Hard-silences `instrument` (release tails included) and forgets
    /// every sounding and scheduled note: transport Stop and app shutdown.
    /// `reset` first (the queued live events are discarded too), then an
    /// explicit note-off per held note (a lone choke event failed to
    /// silence Vital). The caller holds `instrument`, which makes it the
    /// live-event queue's consumer.
    fn apply_reset(&self, instrument: &mut dyn Instrument) {
        self.live_events.discard_all();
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
            };
            instrument.render(&mut scratch, 2, sample_rate, 0.0, 0.0, &transport);
        });
    }

    /// Loads `buffer` into the instrument via `clap.state` (the bundled
    /// Sampler), through its main-thread half; `false` if the plugin has no
    /// state extension.
    pub fn instrument_load_sample(&self, buffer: Arc<AudioBuffer>) -> bool {
        self.with_clap_main_thread(|main| main.load_sample(&buffer))
            .unwrap_or(false)
    }

    /// The CLAP instrument's `clap.state` for a project save, with every
    /// host-side param change delivered first: by the callback while the
    /// stream runs (`heartbeat` is its counter), or directly with no
    /// stream. `None` for a non-CLAP instrument or a plugin without state.
    pub fn save_clap_instrument_state(&self, heartbeat: Option<&AtomicU64>) -> Option<Vec<u8>> {
        match heartbeat {
            Some(heartbeat) => {
                self.with_clap_main_thread(|main| main.await_param_delivery(heartbeat))?;
            }
            None => {
                // Busy only if something renders it after all; the save
                // goes ahead either way.
                let _ = self.with_clap_instrument_offline(|i| i.flush_pending_params_offline());
            }
        }
        self.with_clap_main_thread(|main| main.save_state())
            .flatten()
    }

    /// Runs `f` on the CLAP instrument's main-thread half, if there is one.
    /// Never touches `instrument`.
    pub fn with_clap_main_thread<R>(
        &self,
        f: impl FnOnce(&mut crate::clap_host::ClapMainThread) -> R,
    ) -> Option<R> {
        self.with_native_gui_mut(|gui| gui.as_clap_main_mut().map(f))
            .flatten()
    }

    /// Runs `f` on the CLAP instrument from an audio-role helper thread,
    /// standing in for the audio thread while no stream renders it (a save
    /// with no audio device). `None` if it isn't CLAP, or if something is
    /// rendering it right now (which then delivers the change itself).
    fn with_clap_instrument_offline<R: Send>(
        &self,
        f: impl FnOnce(&mut crate::clap_host::ClapInstrument) -> R + Send,
    ) -> Option<R> {
        crate::audio_role::run_as_audio_role(|| {
            let mut guard = self.instrument.try_lock_audio().ok()?;
            let clap_instrument = guard
                .as_mut()?
                .as_any_mut()
                .downcast_mut::<crate::clap_host::ClapInstrument>()?;
            Some(f(clap_instrument))
        })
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
        let mut guard = self.native_gui.lock_ignore_poison();
        Some(f(&mut **guard.as_mut()?))
    }

    /// See `gui_supported_cache`'s own field doc comment.
    pub fn gui_supported_cache(&self) -> &std::sync::OnceLock<bool> {
        &self.gui_supported_cache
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
            );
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

/// Picks a well-known rate inside `[min_rate, max_rate]`, preferring
/// 48kHz. "Always take the highest rate" was tried first: on a
/// PipeWire/PulseAudio desktop the default device advertises a range
/// like 1..384000Hz regardless of the graph's real rate (usually 48kHz),
/// and running above it made the graph resample or renegotiate
/// continuously — the cause of unexplained callback stalls. Falls back
/// to `max_rate` only if no known rate fits.
fn pick_target_sample_rate(min_rate: u32, max_rate: u32) -> u32 {
    const PREFERRED_SAMPLE_RATES: [u32; 6] = [48_000, 44_100, 192_000, 176_400, 96_000, 88_200];
    PREFERRED_SAMPLE_RATES
        .into_iter()
        .find(|r| (min_rate..=max_rate).contains(r))
        .unwrap_or(max_rate)
}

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

/// The device's best f32 config, preferring stereo — some devices list a
/// mono or multichannel config first, which silently breaks panning.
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

/// Every rate the Settings dialog can offer (filtered to the device's
/// `sample_rate_range`), high to low.
pub const KNOWN_SAMPLE_RATES: [u32; 6] = [192_000, 176_400, 96_000, 88_200, 48_000, 44_100];

/// Every way the audio thread can lose (part of) a block, counted so a
/// glitch is visible instead of silent. Owned by `AudioEngine`, survives
/// stream rebuilds. The audio thread only ever `fetch_add`s (Relaxed);
/// the GUI reads a `snapshot` and may `reset`. Printing happens on the
/// GUI side, never from the audio thread.
#[derive(Default)]
pub struct DropoutCounters {
    /// The callback took longer than its block's real-time budget.
    pub overrun_blocks: AtomicU64,
    /// A gap in the output timeline between two callbacks (see
    /// `is_timeline_gap`).
    pub xruns: AtomicU64,
    /// An error the audio backend reported for the stream.
    pub stream_errors: AtomicU64,
    /// The callback panicked; that block was silent.
    pub panicked_blocks: AtomicU64,
    /// A track's instrument was busy: that track lost a block.
    pub lost_instrument_lock: AtomicU64,
    /// An effect chain or slot was busy: that effect was bypassed (dry)
    /// for a block.
    pub lost_effect_lock: AtomicU64,
}

/// A `DropoutCounters` reading: each counter's name and value, in a fixed
/// order.
pub type DropoutSnapshot = [(&'static str, u64); 6];

impl DropoutCounters {
    fn named(&self) -> [(&'static str, &AtomicU64); 6] {
        [
            ("overrun_blocks", &self.overrun_blocks),
            ("xruns", &self.xruns),
            ("stream_errors", &self.stream_errors),
            ("panicked_blocks", &self.panicked_blocks),
            ("lost_instrument_lock", &self.lost_instrument_lock),
            ("lost_effect_lock", &self.lost_effect_lock),
        ]
    }

    pub fn snapshot(&self) -> DropoutSnapshot {
        self.named()
            .map(|(name, c)| (name, c.load(Ordering::Relaxed)))
    }

    pub fn reset(&self) {
        for (_, c) in self.named() {
            c.store(0, Ordering::Relaxed);
        }
    }

    /// Audio-thread increment; a no-op for 0 so callers can pass a
    /// "misses this block" count without a branch of their own.
    fn add(counter: &AtomicU64, n: u32) {
        if n > 0 {
            counter.fetch_add(n as u64, Ordering::Relaxed);
        }
    }
}

/// The number the Top menu's "⚠ N" shows: every counter except
/// `stream_errors`, which describes the backend rather than a lost block.
pub fn dropout_total(snapshot: &DropoutSnapshot) -> u64 {
    snapshot
        .iter()
        .filter(|(name, _)| *name != "stream_errors")
        .map(|(_, n)| n)
        .sum()
}

/// `name=value` for every non-zero counter, space-separated.
pub fn dropout_breakdown(snapshot: &DropoutSnapshot) -> String {
    snapshot
        .iter()
        .filter(|(_, n)| *n > 0)
        .map(|(name, n)| format!("{name}={n}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether the time between two callbacks' output timestamps shows a gap
/// in the output timeline: longer than the previous callback's frames
/// last, plus a tolerance of `max(1 ms, a quarter block)` for scheduling
/// jitter.
///
/// This measures the callback timeline, not the device's: one late
/// callback that the device buffer (several periods) absorbs, with a burst
/// of short callbacks catching up afterwards, counts too. Accepted: the
/// gaps actually seen on the dev machine were longer than the whole
/// buffer with no catch-up burst after them, i.e. real underruns.
fn is_timeline_gap(elapsed: std::time::Duration, prev_frames: usize, sample_rate: u32) -> bool {
    let block = std::time::Duration::from_secs_f64(prev_frames as f64 / sample_rate.max(1) as f64);
    let tolerance = (block / 4).max(std::time::Duration::from_millis(1));
    elapsed > block + tolerance
}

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
    /// callback.
    observed_buffer_frames: Arc<AtomicU32>,
    playing: Arc<AtomicBool>,
    playhead_samples: Arc<AtomicU64>,
    tempo_bpm_bits: Arc<AtomicU32>,
    time_sig_num: Arc<AtomicU32>,
    time_sig_den: Arc<AtomicU32>,
    /// Where playback wraps, in beats — the GUI pushes the song's length
    /// here every frame.
    loop_length_beats_bits: Arc<AtomicU32>,
    /// Master hard-clip oversampling factor (1/2/4/8, see `oversampling`).
    oversampling_factor_bits: Arc<AtomicU32>,
    /// The highest per-block share of the real-time budget since the GUI
    /// last took it, 0..100 (past 100 on an overrun). A peak, not the
    /// latest block, so a one-block spike between two GUI frames still
    /// shows; the GUI adds peak-hold on top.
    cpu_load: Arc<AtomicF32>,
    master_volume_bits: Arc<AtomicU32>,
    master_pan_bits: Arc<AtomicU32>,
    /// Master peak level in dBFS, post hard-clip (combined, both
    /// channels) -- feeds the loudness chart.
    master_level_dbfs_bits: Arc<AtomicU32>,
    /// Master peak level in dBFS, post hard-clip, split by channel --
    /// feeds the Mixer's Master Pan (left) and Gain (right) VU discs, the
    /// same treatment `TrackHandle::level_l_dbfs_bits` gives every track.
    master_level_l_dbfs_bits: Arc<AtomicU32>,
    master_level_r_dbfs_bits: Arc<AtomicU32>,
    /// Master momentary LUFS and dB(A), from the same block.
    master_level_lufs_bits: Arc<AtomicU32>,
    master_level_dba_bits: Arc<AtomicU32>,
    tracks: Arc<Published<Vec<Arc<TrackHandle>>>>,
    /// Master insert chain, run once on the summed mix.
    pub master_effects: Arc<EffectChain>,
    /// Track-bound automation, evaluated once per block against the
    /// playhead.
    automation_tracks: Arc<Published<Vec<crate::automation::PlacedAutomationTrack>>>,
    /// Clip-bound automation lanes, emitted as MIDI CC/pitch bend to the
    /// named track's instrument (see `PlacedMidiAutomation`).
    midi_automation: Arc<Published<Vec<crate::automation::PlacedMidiAutomation>>>,
    /// A pending Stop/seek position (`NO_SEEK` for none), applied by the
    /// callback itself so `playhead_samples` has exactly one writer.
    pending_seek: Arc<AtomicU64>,
    /// Incremented per callback; the GUI watchdog rebuilds the stream if
    /// it stops moving (an unrecovered ALSA underrun, observed live).
    heartbeat: Arc<AtomicU64>,
    dropouts: Arc<DropoutCounters>,
    /// Bumped by `stop` (and `reset_all_and_wait`) to ask for every
    /// instrument to be reset; the callback resets each track whose
    /// `TrackHandle::reset_applied` is behind, at its next block, on the
    /// audio thread (`apply_reset`).
    reset_generation: Arc<AtomicU64>,
    /// The Browser's sample-audition voice.
    preview: Arc<PreviewPlayer>,
    /// Whether the top bar's metronome toggle is on -- clicked on every
    /// beat while playing (`mix_callback`'s own scan), independent of
    /// the count-in below.
    metronome_enabled: Arc<AtomicBool>,
    /// A pre-roll count-in in progress: nonzero while one bar's worth of
    /// samples remain (see `start_count_in`). `playing` stays `false`
    /// throughout, so nothing else (note scheduling, playhead advance,
    /// recording) starts early; only the click itself sounds.
    count_in_target_samples: Arc<AtomicU32>,
    count_in_elapsed_samples: Arc<AtomicU32>,
    /// Set once by the callback when a count-in finishes; the GUI polls
    /// and clears it (`take_count_in_finished`), then starts playback for
    /// real.
    count_in_finished: Arc<AtomicBool>,
    /// Set by the callback after `REBUILD_AFTER_CONSECUTIVE_PANICS`
    /// panicking blocks in a row; the GUI watchdog rebuilds the stream
    /// (`take_needs_rebuild`), which recreates all of the callback's state.
    needs_rebuild: Arc<AtomicBool>,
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

        let playing = Arc::new(AtomicBool::new(false));
        let playhead_samples = Arc::new(AtomicU64::new(0));
        let tempo_bpm_bits = Arc::new(AtomicU32::new(120f32.to_bits()));
        let time_sig_num = Arc::new(AtomicU32::new(4));
        let time_sig_den = Arc::new(AtomicU32::new(4));
        let loop_length_beats_bits = Arc::new(AtomicU32::new(total_beats(4).to_bits()));
        let oversampling_factor_bits =
            Arc::new(AtomicU32::new(default_oversampling_factor(target_rate)));
        let cpu_load = Arc::new(AtomicF32::new(0.0));
        let master_volume_bits = Arc::new(AtomicU32::new(100f32.to_bits()));
        let master_pan_bits = Arc::new(AtomicU32::new(50f32.to_bits()));
        let master_level_dbfs_bits = Arc::new(AtomicU32::new(f32::NEG_INFINITY.to_bits()));
        let master_level_l_dbfs_bits = Arc::new(AtomicU32::new(f32::NEG_INFINITY.to_bits()));
        let master_level_r_dbfs_bits = Arc::new(AtomicU32::new(f32::NEG_INFINITY.to_bits()));
        let master_level_lufs_bits = Arc::new(AtomicU32::new(f32::NEG_INFINITY.to_bits()));
        let master_level_dba_bits = Arc::new(AtomicU32::new(f32::NEG_INFINITY.to_bits()));
        let tracks: Arc<Published<Vec<Arc<TrackHandle>>>> = Arc::new(Published::new(Vec::new()));
        let master_effects = Arc::new(EffectChain::new());
        let observed_buffer_frames = Arc::new(AtomicU32::new(0));
        let automation_tracks: Arc<Published<Vec<crate::automation::PlacedAutomationTrack>>> =
            Arc::new(Published::new(Vec::new()));
        let midi_automation: Arc<Published<Vec<crate::automation::PlacedMidiAutomation>>> =
            Arc::new(Published::new(Vec::new()));
        let pending_seek = Arc::new(AtomicU64::new(NO_SEEK));
        let heartbeat = Arc::new(AtomicU64::new(0));
        let dropouts = Arc::new(DropoutCounters::default());
        let reset_generation = Arc::new(AtomicU64::new(0));
        let preview = Arc::new(PreviewPlayer::new());
        let metronome_enabled = Arc::new(AtomicBool::new(false));
        let count_in_target_samples = Arc::new(AtomicU32::new(0));
        let count_in_elapsed_samples = Arc::new(AtomicU32::new(0));
        let needs_rebuild = Arc::new(AtomicBool::new(false));
        let count_in_finished = Arc::new(AtomicBool::new(false));

        // 512 frames by default: responsive, and clear of the sizes that
        // crackle.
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
            cpu_load.clone(),
            master_volume_bits.clone(),
            master_pan_bits.clone(),
            master_level_dbfs_bits.clone(),
            master_level_l_dbfs_bits.clone(),
            master_level_r_dbfs_bits.clone(),
            master_level_lufs_bits.clone(),
            master_level_dba_bits.clone(),
            tracks.clone(),
            master_effects.clone(),
            observed_buffer_frames.clone(),
            automation_tracks.clone(),
            midi_automation.clone(),
            heartbeat.clone(),
            dropouts.clone(),
            reset_generation.clone(),
            pending_seek.clone(),
            preview.clone(),
            metronome_enabled.clone(),
            count_in_target_samples.clone(),
            count_in_elapsed_samples.clone(),
            count_in_finished.clone(),
            needs_rebuild.clone(),
        )?;

        Ok(Self {
            stream: Some(stream),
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
            cpu_load,
            master_volume_bits,
            master_pan_bits,
            master_level_dbfs_bits,
            master_level_l_dbfs_bits,
            master_level_r_dbfs_bits,
            master_level_lufs_bits,
            master_level_dba_bits,
            tracks,
            master_effects,
            automation_tracks,
            midi_automation,
            pending_seek,
            heartbeat,
            dropouts,
            reset_generation,
            preview,
            metronome_enabled,
            count_in_target_samples,
            count_in_elapsed_samples,
            count_in_finished,
            needs_rebuild,
        })
    }

    /// See `PreviewPlayer::play`.
    pub fn preview_play(&self, buffer: Arc<AudioBuffer>) {
        self.preview.play(buffer);
    }

    /// See `PreviewPlayer::play_stream`.
    pub fn preview_play_stream(&self, stream: Arc<PreviewStream>) {
        self.preview.play_stream(stream);
    }

    /// The callback's heartbeat itself, for a GUI-side wait on the audio
    /// thread (`wait_while_callback_runs`).
    pub fn heartbeat_counter(&self) -> &AtomicU64 {
        &self.heartbeat
    }

    /// See `heartbeat`.
    pub fn heartbeat(&self) -> u64 {
        self.heartbeat.load(Ordering::Relaxed)
    }

    /// Whether the callback asked for a stream rebuild (see
    /// `needs_rebuild`), cleared on read.
    pub fn take_needs_rebuild(&self) -> bool {
        self.needs_rebuild.swap(false, Ordering::Acquire)
    }

    /// See `DropoutCounters`.
    pub fn dropouts(&self) -> &DropoutCounters {
        &self.dropouts
    }

    /// Called every GUI frame; publishes only when the list changed.
    pub fn set_automation_tracks(&self, tracks: Vec<crate::automation::PlacedAutomationTrack>) {
        self.automation_tracks
            .publish_if_changed(tracks, |a, b| a == b);
    }

    /// Called every GUI frame; publishes only when the list changed.
    pub fn set_midi_automation(&self, lanes: Vec<crate::automation::PlacedMidiAutomation>) {
        self.midi_automation
            .publish_if_changed(lanes, |a, b| a == b);
    }

    /// GUI, once per frame: drops every value the audio thread replaced
    /// since the last frame (track lists, notes, routes, automation,
    /// inputs, the preview source), on this thread.
    pub fn collect_retired(&self) {
        self.tracks.collect_retired();
        self.tracks
            .with_published(|tracks| tracks.iter().for_each(|t| t.collect_retired()));
        self.automation_tracks.collect_retired();
        self.midi_automation.collect_retired();
        self.preview.collect_retired();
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
        let tracks = self.tracks.with_published(|tracks| tracks.clone());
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
            self.playing.clone(),
            self.playhead_samples.clone(),
            self.tempo_bpm_bits.clone(),
            self.time_sig_num.clone(),
            self.time_sig_den.clone(),
            self.loop_length_beats_bits.clone(),
            self.oversampling_factor_bits.clone(),
            self.cpu_load.clone(),
            self.master_volume_bits.clone(),
            self.master_pan_bits.clone(),
            self.master_level_dbfs_bits.clone(),
            self.master_level_l_dbfs_bits.clone(),
            self.master_level_r_dbfs_bits.clone(),
            self.master_level_lufs_bits.clone(),
            self.master_level_dba_bits.clone(),
            self.tracks.clone(),
            self.master_effects.clone(),
            self.observed_buffer_frames.clone(),
            self.automation_tracks.clone(),
            self.midi_automation.clone(),
            self.heartbeat.clone(),
            self.dropouts.clone(),
            self.reset_generation.clone(),
            self.pending_seek.clone(),
            self.preview.clone(),
            self.metronome_enabled.clone(),
            self.count_in_target_samples.clone(),
            self.count_in_elapsed_samples.clone(),
            self.count_in_finished.clone(),
            self.needs_rebuild.clone(),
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
            self.reset_generation.load(Ordering::Acquire),
            Ordering::Relaxed,
        );
        self.tracks.edit(|tracks| tracks.push(handle.clone()));
        handle
    }

    /// The track's last `Arc` held by the audio thread comes back through
    /// `collect_retired`, so the handle (and its plugins) is never dropped
    /// on the audio thread.
    pub fn remove_track(&self, track: &Arc<TrackHandle>) {
        self.tracks
            .edit(|tracks| tracks.retain(|t| !Arc::ptr_eq(t, track)));
    }

    pub fn set_playing(&self, playing: bool) {
        self.playing.store(playing, Ordering::Relaxed);
    }

    pub fn is_playing(&self) -> bool {
        self.playing.load(Ordering::Relaxed)
    }

    pub fn stop(&self) {
        self.playing.store(false, Ordering::Relaxed);
        // A count-in in progress (metronome-on Play, not yet actually
        // playing) is cancelled the same way -- see `start_count_in`.
        self.count_in_target_samples.store(0, Ordering::Relaxed);
        self.count_in_elapsed_samples.store(0, Ordering::Relaxed);
        self.count_in_finished.store(false, Ordering::Relaxed);
        // Posted for the callback to apply — see `pending_seek`.
        self.pending_seek.store(0, Ordering::Relaxed);
        // Last, with Release: a callback that sees the new generation also
        // sees `playing == false`, so it never schedules new notes in the
        // block it resets in.
        self.reset_generation.fetch_add(1, Ordering::Release);
    }

    /// Resets every instrument and waits until it happened, for shutdown,
    /// where no further audio block may come to deliver the note-offs.
    /// Bumps the generation, then polls each track's acknowledgement every
    /// 2 ms, for at most `timeout`, stopping early once the callback's
    /// heartbeat hasn't moved for 50 ms (the stream is dead). Tracks that
    /// didn't acknowledge get `TrackHandle::reset_offline`.
    pub fn reset_all_and_wait(&self, timeout: std::time::Duration) {
        let target = self.reset_generation.fetch_add(1, Ordering::Release) + 1;
        let tracks = self.tracks.with_published(|tracks| tracks.clone());
        let unacknowledged = wait_for_reset_acks(&tracks, target, &self.heartbeat, timeout);
        for track in unacknowledged {
            track.reset_offline(self.sample_rate);
            track.reset_applied.store(target, Ordering::Release);
        }
    }

    pub fn set_metronome_enabled(&self, enabled: bool) {
        self.metronome_enabled.store(enabled, Ordering::Relaxed);
    }

    /// Whether a pre-roll count-in is currently running (see
    /// `start_count_in`) -- `toggle_playback`/`start_transport_for_
    /// recording` treat this the same as "already playing" so pressing
    /// Play/Record again mid-count-in stops it instead of stacking a
    /// second one.
    pub fn is_counting_in(&self) -> bool {
        self.count_in_target_samples.load(Ordering::Relaxed) > 0
    }

    /// Starts a one-bar count-in at the current tempo/time signature:
    /// `playing` stays `false` (so nothing else starts early) while
    /// `mix_callback` clicks out the bar and counts down; once it
    /// finishes, `take_count_in_finished` reports it so the GUI can
    /// start playback for real. Ignores whatever `metronome_enabled` does
    /// after this point -- once started, a count-in always finishes on
    /// schedule rather than getting stuck if the toggle changes mid-way.
    pub fn start_count_in(&self) {
        let time_sig_num = self.time_sig_num.load(Ordering::Relaxed).max(1);
        let tempo = load_f32(&self.tempo_bpm_bits).max(1.0) as f64;
        let bar_samples =
            beats_to_sample(time_sig_num as f64, tempo, self.sample_rate as f64).max(1) as u32;
        self.count_in_elapsed_samples.store(0, Ordering::Relaxed);
        self.count_in_finished.store(false, Ordering::Relaxed);
        // Set last: this is what `is_counting_in` checks, so a concurrent
        // reader never sees a nonzero target before elapsed/finished are
        // already reset.
        self.count_in_target_samples
            .store(bar_samples, Ordering::Release);
    }

    /// Whether a count-in just finished, cleared on read. The GUI's
    /// response is simply to start playback for real (`set_playing(true)`).
    pub fn take_count_in_finished(&self) -> bool {
        self.count_in_finished.swap(false, Ordering::Relaxed)
    }

    pub fn seek(&self, beats: f32) {
        let tempo = load_f32(&self.tempo_bpm_bits);
        let samples = (beats.max(0.0) / tempo * 60.0 * self.sample_rate as f32) as u64;
        self.pending_seek
            .store(samples.min(NO_SEEK - 1), Ordering::Relaxed);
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

    /// Loop length in beats, pushed every frame from the song's length.
    pub fn set_loop_length_beats(&self, beats: f32) {
        store_f32(&self.loop_length_beats_bits, beats.max(1.0));
    }

    /// Anything other than 1/2/4/8 acts as 1 (see `oversampling`).
    pub fn set_oversampling_factor(&self, factor: u32) {
        self.oversampling_factor_bits
            .store(factor, Ordering::Relaxed);
    }

    /// The peak CPU load since the last call (see `cpu_load`); resets it.
    pub fn take_cpu_load_peak_percent(&self) -> f32 {
        self.cpu_load.swap(0.0)
    }

    pub fn set_master_volume(&self, v: f32) {
        store_f32(&self.master_volume_bits, v);
    }

    pub fn set_master_pan(&self, v: f32) {
        store_f32(&self.master_pan_bits, v);
    }

    /// Master peak, dBFS, post hard-clip (combined, both channels).
    pub fn master_level_dbfs(&self) -> f32 {
        load_f32(&self.master_level_dbfs_bits)
    }

    /// Master left-channel peak, dBFS, post hard-clip.
    pub fn master_level_l_dbfs(&self) -> f32 {
        load_f32(&self.master_level_l_dbfs_bits)
    }

    /// Master right-channel peak, dBFS, post hard-clip.
    pub fn master_level_r_dbfs(&self) -> f32 {
        load_f32(&self.master_level_r_dbfs_bits)
    }

    /// Master momentary LUFS.
    pub fn master_level_lufs(&self) -> f32 {
        load_f32(&self.master_level_lufs_bits)
    }

    /// Master A-weighted RMS.
    pub fn master_level_dba(&self) -> f32 {
        load_f32(&self.master_level_dba_bits)
    }

    pub fn playhead_beats(&self) -> f32 {
        let samples = self.playhead_samples.load(Ordering::Relaxed) as f32;
        let tempo = load_f32(&self.tempo_bpm_bits);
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
    cpu_load: Arc<AtomicF32>,
    master_volume_bits: Arc<AtomicU32>,
    master_pan_bits: Arc<AtomicU32>,
    master_level_dbfs_bits: Arc<AtomicU32>,
    master_level_l_dbfs_bits: Arc<AtomicU32>,
    master_level_r_dbfs_bits: Arc<AtomicU32>,
    master_level_lufs_bits: Arc<AtomicU32>,
    master_level_dba_bits: Arc<AtomicU32>,
    tracks: Arc<Published<Vec<Arc<TrackHandle>>>>,
    master_effects: Arc<EffectChain>,
    observed_buffer_frames: Arc<AtomicU32>,
    automation_tracks: Arc<Published<Vec<crate::automation::PlacedAutomationTrack>>>,
    midi_automation: Arc<Published<Vec<crate::automation::PlacedMidiAutomation>>>,
    heartbeat: Arc<AtomicU64>,
    dropouts: Arc<DropoutCounters>,
    reset_generation: Arc<AtomicU64>,
    pending_seek: Arc<AtomicU64>,
    preview: Arc<PreviewPlayer>,
    metronome_enabled: Arc<AtomicBool>,
    count_in_target_samples: Arc<AtomicU32>,
    count_in_elapsed_samples: Arc<AtomicU32>,
    count_in_finished: Arc<AtomicBool>,
    needs_rebuild: Arc<AtomicBool>,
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
        playing.load(Ordering::Acquire),
        reset_generation.load(Ordering::Acquire),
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
    let stream_error_dropouts = dropouts.clone();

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
                        dropouts.xruns.fetch_add(1, Ordering::Relaxed);
                    }
                }
                previous_callback = Some((playback, frames));
                // A plain counter, never a timestamp: nothing here can stall.
                heartbeat.fetch_add(1, Ordering::Relaxed);
                // cpal's ALSA backend can hand over more frames than any
                // buffer is sized for (a long default period at a high rate,
                // or the catch-up after an xrun), so render in blocks of at
                // most `MAX_BLOCK_FRAMES`. Each `mix_callback` call is a
                // self-contained block (playhead, count-in and loop wrap all
                // advance per call), so splitting a callback is exact.
                let panicked =
                    render_in_blocks(output, out_channels, &mut consecutive_panics, |block| {
                        mix_callback(
                            block,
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
                            &master_level_l_dbfs_bits,
                            &master_level_r_dbfs_bits,
                            &master_level_lufs_bits,
                            &master_level_dba_bits,
                            &tracks,
                            &master_effects,
                            &mut scratch.track,
                            &mut scratch.sidechain,
                            &mut scratch.input,
                            &mut scratch.routing,
                            &mut scratch.a_weighting,
                            &mut scratch.k_weighting,
                            &mut scratch.oversamplers,
                            &cpu_load,
                            &dropouts,
                            &reset_generation,
                            &automation_tracks,
                            &midi_automation,
                            &pending_seek,
                            &preview,
                            &metronome_enabled,
                            &count_in_target_samples,
                            &count_in_elapsed_samples,
                            &count_in_finished,
                            &mut scratch.metronome,
                        );
                    });
                // Counted, not printed: this is the audio thread (the GUI
                // reports `DropoutCounters`).
                DropoutCounters::add(&dropouts.panicked_blocks, panicked);
                if consecutive_panics >= REBUILD_AFTER_CONSECUTIVE_PANICS {
                    needs_rebuild.store(true, Ordering::Release);
                }
            },
            move |err| {
                stream_error_dropouts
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
    segment: &Segment,
) {
    let prior_due = track.scheduled_note_off_sample(pitch);
    if prior_due < i64::MAX {
        note_offs.push((pitch, segment.offset_of(prior_due).min(offset)));
    }
    track.mark_note_on(pitch);
    track.schedule_note_off(pitch, end_sample);
    note_ons.push((pitch, velocity, offset));
}

/// One block's clip-note scheduling for one track, sample-accurate.
///
/// Without a wrap it is one segment, `[base, base + frames)`. With a loop
/// wrap at offset `w` (`wrap_at`, see `loop_wrap_offset`) it is:
/// 1. the segment up to the loop end, `[base, base + w)`, skipped when
///    `w == 0`;
/// 2. every note still sounding from clip playback (a scheduled deadline)
///    cut at `w`. Live keys have no deadline, so a held key keeps sounding
///    across the wrap;
/// 3. the segment from the loop start, `[0, frames - w)`, delivered at
///    offsets `w..`, with no catch-up onsets (nothing before sample 0 can
///    be owed).
#[allow(clippy::too_many_arguments)]
fn schedule_block(
    track: &TrackHandle,
    instrument: &mut dyn Instrument,
    note_offs: &mut Vec<(u8, u32)>,
    note_ons: &mut Vec<(u8, u8, u32)>,
    base: i64,
    frames: usize,
    wrap_at: Option<u32>,
    tempo64: f64,
    sr64: f64,
) {
    let Some(w) = wrap_at else {
        schedule_segment(
            track, instrument, note_offs, note_ons, base, frames, 0, true, tempo64, sr64,
        );
        sweep_note_offs(track, instrument, base, frames, 0);
        return;
    };
    let w_frames = w as usize;
    if w_frames > 0 {
        schedule_segment(
            track, instrument, note_offs, note_ons, base, w_frames, 0, true, tempo64, sr64,
        );
        sweep_note_offs(track, instrument, base, w_frames, 0);
    }
    for pitch in 0u8..128 {
        if track.scheduled_note_off_sample(pitch) < i64::MAX {
            instrument.note_off_at(pitch, w);
            track.mark_note_off(pitch);
            track.clear_scheduled_note_off(pitch);
        }
    }
    let rest = frames - w_frames;
    if rest > 0 {
        schedule_segment(
            track, instrument, note_offs, note_ons, 0, rest, w, false, tempo64, sr64,
        );
        sweep_note_offs(track, instrument, 0, rest, w);
    }
}

/// Onsets of the track's clip notes (MIDI and sample clips) that fall in
/// the song-time segment `[seg_start, seg_start + seg_len)`, delivered at
/// `offset_base + (onset - seg_start)` in the block. With `allow_catch_up`,
/// a note whose start already passed without firing (playback started or
/// jumped past it, or a tempo change moved it) fires at the segment's
/// first frame. `seg_len` must be at least 1.
///
/// Onsets and their paired note-offs are collected first, then delivered
/// offs before ons: a pitch still sounding from an earlier note gets that
/// note's own note-off no later than the new onset. `sweep_note_offs` runs
/// *after* this, so a note ending in this segment isn't first marked
/// inactive and then re-fired as a catch-up onset.
#[allow(clippy::too_many_arguments)]
fn schedule_segment(
    track: &TrackHandle,
    instrument: &mut dyn Instrument,
    note_offs: &mut Vec<(u8, u32)>,
    note_ons: &mut Vec<(u8, u8, u32)>,
    seg_start: i64,
    seg_len: usize,
    offset_base: u32,
    allow_catch_up: bool,
    tempo64: f64,
    sr64: f64,
) {
    let seg_end = seg_start + seg_len as i64;
    let segment = Segment {
        start: seg_start,
        len: seg_len,
        offset_base,
    };
    note_offs.clear();
    note_ons.clear();

    if let Some(notes) = track.midi_notes.current() {
        for note in notes.in_segment(seg_start, seg_end, tempo64, sr64) {
            let start_sample = beats_to_sample(note.start_beat as f64, tempo64, sr64);
            let end_sample = beats_to_sample(
                note.start_beat as f64 + note.length_beats as f64,
                tempo64,
                sr64,
            );
            let ordinary_onset = start_sample >= seg_start && start_sample < seg_end;
            // `!is_note_active` alone decides: it also lets two genuinely
            // overlapping same-pitch notes both trigger via `ordinary_onset`.
            let catch_up_onset = allow_catch_up
                && start_sample < seg_start
                && end_sample > seg_start
                && !track.is_note_active(note.note);
            if ordinary_onset || catch_up_onset {
                let offset = if ordinary_onset {
                    segment.offset_of(start_sample)
                } else {
                    offset_base
                };
                queue_onset(
                    track,
                    note_offs,
                    note_ons,
                    note.note,
                    note.velocity,
                    offset,
                    end_sample,
                    &segment,
                );
            }
        }
    }
    // Sample-clip playback: the same onset scan, triggering a fixed
    // note/velocity (see `PlacedSampleNote`) on the bundled Sampler — an
    // always-empty list on any other track kind.
    if let Some(notes) = track.sample_notes.current() {
        for note in notes.in_segment(seg_start, seg_end, tempo64, sr64) {
            let start_sample = beats_to_sample(note.start_beat as f64, tempo64, sr64);
            let end_sample = beats_to_sample(
                note.start_beat as f64 + note.length_beats as f64,
                tempo64,
                sr64,
            );
            let ordinary_onset = start_sample >= seg_start && start_sample < seg_end;
            let catch_up_onset = allow_catch_up
                && start_sample < seg_start
                && end_sample > seg_start
                && !track.is_note_active(SAMPLE_CLIP_TRIGGER_NOTE);
            if ordinary_onset || catch_up_onset {
                // How far into the sample this trigger begins: the clip's
                // trim, plus — on a catch-up — how far past the clip's
                // nominal start this segment already is.
                let extra_beats = if catch_up_onset {
                    ((seg_start as f64 / sr64 / 60.0 * tempo64) - note.start_beat as f64).max(0.0)
                } else {
                    0.0
                };
                let offset_beats = note.trim_start_beats as f64 + extra_beats;
                let offset_fraction = if note.natural_length_beats > 0.0 {
                    (offset_beats / note.natural_length_beats as f64).clamp(0.0, 1.0) as f32
                } else {
                    0.0
                };
                if let Some(clap_instrument) = instrument
                    .as_any_mut()
                    .downcast_mut::<crate::clap_host::ClapInstrument>()
                {
                    clap_instrument.set_param_by_name("Start Offset", offset_fraction);
                }
                let offset = if ordinary_onset {
                    segment.offset_of(start_sample)
                } else {
                    offset_base
                };
                queue_onset(
                    track,
                    note_offs,
                    note_ons,
                    SAMPLE_CLIP_TRIGGER_NOTE,
                    127,
                    offset,
                    end_sample,
                    &segment,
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
}

/// Note-off sweep over one segment (see `schedule_segment`): every pitch
/// whose scheduled deadline falls inside (or, after a tempo change,
/// before) it. Deadlines are frozen at onset time
/// (`TrackHandle::scheduled_off_sample`), so a tempo change can't move one
/// behind the playhead and leave the note stuck on.
fn sweep_note_offs(
    track: &TrackHandle,
    instrument: &mut dyn Instrument,
    seg_start: i64,
    seg_len: usize,
    offset_base: u32,
) {
    let segment = Segment {
        start: seg_start,
        len: seg_len,
        offset_base,
    };
    let seg_end = seg_start + seg_len as i64;
    for pitch in 0u8..128 {
        let due_at = track.scheduled_note_off_sample(pitch);
        if due_at < i64::MAX && due_at < seg_end {
            track.mark_note_off(pitch);
            track.clear_scheduled_note_off(pitch);
            instrument.note_off_at(pitch, segment.offset_of(due_at));
        }
    }
}

/// A stretch of song time `[start, start + len)` delivered at block offsets
/// `offset_base..offset_base + len`.
struct Segment {
    start: i64,
    len: usize,
    offset_base: u32,
}

impl Segment {
    /// Where a song-time sample lands in the block (see `block_offset`).
    fn offset_of(&self, sample: i64) -> u32 {
        self.offset_base + block_offset(sample, self.start, self.len)
    }
}

/// Where this block wraps back to the loop start, if it does, as a frame
/// offset: `Some(0)` when the block starts at or past the loop end (the
/// loop was shortened live, or the previous block ended exactly on it),
/// `Some(w)` with `0 < w < frames` when the loop end falls strictly inside
/// the block, else `None`. `total == 0` means no loop.
fn loop_wrap_offset(base: u64, frames: usize, total: u64) -> Option<u32> {
    if total == 0 {
        None
    } else if base >= total {
        Some(0)
    } else if base + frames as u64 > total {
        Some((total - base) as u32)
    } else {
        None
    }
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
    master_level_l_dbfs_bits: &AtomicU32,
    master_level_r_dbfs_bits: &AtomicU32,
    master_level_lufs_bits: &AtomicU32,
    master_level_dba_bits: &AtomicU32,
    tracks: &Published<Vec<Arc<TrackHandle>>>,
    master_effects: &EffectChain,
    track_scratch: &mut Vec<f32>,
    // Reused sidechain-lookup scratch (see the closure below).
    sidechain_scratch: &mut Vec<f32>,
    // Reused live-input scratch (stereo-interleaved), see the bound-input
    // mixing step below.
    input_scratch: &mut Vec<f32>,
    // See `RoutingScratch`.
    routing_scratch: &mut RoutingScratch,
    master_a_weighting: &mut [crate::metering::AWeighting],
    master_k_weighting: &mut [crate::metering::KWeighting],
    oversamplers: &mut [crate::oversampling::ChannelOversampler],
    cpu_load: &AtomicF32,
    dropouts: &DropoutCounters,
    reset_generation: &AtomicU64,
    automation_tracks: &Published<Vec<crate::automation::PlacedAutomationTrack>>,
    midi_automation: &Published<Vec<crate::automation::PlacedMidiAutomation>>,
    pending_seek: &AtomicU64,
    preview: &PreviewPlayer,
    metronome_enabled: &AtomicBool,
    count_in_target_samples: &AtomicU32,
    count_in_elapsed_samples: &AtomicU32,
    count_in_finished: &AtomicBool,
    metronome: &mut Metronome,
) {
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
    preview.process_into(output, out_channels);

    let frame_count = output.len() / out_channels;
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
    let base_sample = playhead_samples.load(Ordering::Relaxed);
    let tempo = load_f32(tempo_bpm_bits).max(1.0);
    let master = load_f32(master_volume_bits) / 100.0;
    let sr64 = sample_rate as f64;
    let tempo64 = tempo as f64;
    // The loop wraps inside this callback, at its exact frame (see
    // `loop_wrap_offset`, `schedule_block`). The loop is always on: its
    // length is pushed every frame from the song's length.
    let loop_total_samples = if is_playing {
        let loop_length_beats = load_f32(loop_length_beats_bits).max(1.0);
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

    if track_scratch.len() != output.len() {
        track_scratch.resize(output.len(), 0.0);
    }

    // Everything the GUI published since the last block, installed before
    // anything reads it, so the whole block sees one consistent state.
    tracks.refresh();
    automation_tracks.refresh();
    midi_automation.refresh();
    // `current` can't miss: only this thread locks it.
    if let Some(tracks) = tracks.current() {
        for track in tracks.iter() {
            track.refresh_published();
        }
        // Track-bound automation, evaluated once per block while playing (a
        // stopped transport shouldn't fight a manual knob edit). Several
        // tracks targeting one parameter *sum*, then clamp to 0..100%, in
        // track-list order for determinism; the percent is scaled into the
        // target's range.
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
                                    0 => {
                                        handle.volume_control.apply_automated_percent(value_percent)
                                    }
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

        // Clip-bound automation: resolved to MIDI CC/pitch bend on the named
        // track's instrument, never through `ParameterId`, and sent only when
        // the wire value changed (`sent_controllers`), plus once on the first
        // block after a seek or a loop wrap.
        let seeked = target != NO_SEEK;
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
                    let (slot, value) =
                        controller_slot(entry.target, value_percent.clamp(0.0, 100.0));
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
                            track_scratch[f * out_channels + 1] +=
                                input_scratch[f * 2 + 1] * in_gain;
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

    // Master inserts, on the summed mix. No sidechain here: the per-track
    // taps live under the `tracks` lock already released above, and the
    // UI hides the Routing tab for Master slots.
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

    // Hard clip: the final safety net. Oversampled so the clip's harmonics
    // don't fold back as aliasing (see `oversampling`).
    let oversampling_factor = oversampling_factor_bits.load(Ordering::Relaxed);
    for (ch, sampler) in oversamplers.iter_mut().enumerate().take(out_channels) {
        sampler.process_clip_interleaved(output, ch, out_channels, oversampling_factor);
    }

    // Master VU reading, post-clip: combined (feeds the loudness chart)
    // and split by channel (feeds the Mixer's Pan/Gain VU discs -- see
    // `master_level_l_dbfs_bits`'s own doc comment).
    store_f32(master_level_dbfs_bits, crate::metering::dbfs_peak(output));
    if out_channels >= 2 {
        store_f32(
            master_level_l_dbfs_bits,
            crate::metering::dbfs_peak_channel(output, 0, out_channels),
        );
        store_f32(
            master_level_r_dbfs_bits,
            crate::metering::dbfs_peak_channel(output, 1, out_channels),
        );
    } else {
        let combined = crate::metering::dbfs_peak(output);
        store_f32(master_level_l_dbfs_bits, combined);
        store_f32(master_level_r_dbfs_bits, combined);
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
mod bus_routing_tests {
    use super::*;

    /// A constant signal regardless of note state.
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

    /// Records every note-on/off pitch, for scheduling tests.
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
        tracks: Published<Vec<Arc<TrackHandle>>>,
        playing: AtomicBool,
        playhead_samples: AtomicU64,
        tempo_bpm_bits: AtomicU32,
        time_sig_num: AtomicU32,
        time_sig_den: AtomicU32,
        loop_length_beats_bits: AtomicU32,
        oversampling_factor_bits: AtomicU32,
        cpu_load: AtomicF32,
        dropouts: DropoutCounters,
        reset_generation: AtomicU64,
        master_volume_bits: AtomicU32,
        master_pan_bits: AtomicU32,
        master_level_dbfs_bits: AtomicU32,
        master_level_l_dbfs_bits: AtomicU32,
        master_level_r_dbfs_bits: AtomicU32,
        master_level_lufs_bits: AtomicU32,
        master_level_dba_bits: AtomicU32,
        master_effects: EffectChain,
        automation_tracks: Published<Vec<crate::automation::PlacedAutomationTrack>>,
        midi_automation: Published<Vec<crate::automation::PlacedMidiAutomation>>,
        pending_seek: AtomicU64,
        preview: PreviewPlayer,
        metronome_enabled: AtomicBool,
        count_in_target_samples: AtomicU32,
        count_in_elapsed_samples: AtomicU32,
        count_in_finished: AtomicBool,
        /// Persisted across blocks like the real callback's, so the
        /// allocation test exercises the reuse (and so a metronome click
        /// can be tested continuing to ring across a `render_block` call).
        routing_scratch: Mutex<RoutingScratch>,
        metronome: Mutex<Metronome>,
    }

    impl MixHarness {
        fn new(tracks: Vec<Arc<TrackHandle>>) -> Self {
            Self {
                tracks: Published::new(tracks),
                playing: AtomicBool::new(false),
                playhead_samples: AtomicU64::new(0),
                tempo_bpm_bits: AtomicU32::new(120f32.to_bits()),
                time_sig_num: AtomicU32::new(4),
                time_sig_den: AtomicU32::new(4),
                loop_length_beats_bits: AtomicU32::new(total_beats(4).to_bits()),
                // 1x: a plain clip, so tests can assert exact sample values.
                oversampling_factor_bits: AtomicU32::new(1),
                cpu_load: AtomicF32::new(0.0),
                dropouts: DropoutCounters::default(),
                reset_generation: AtomicU64::new(0),
                master_volume_bits: AtomicU32::new(100f32.to_bits()),
                master_pan_bits: AtomicU32::new(50f32.to_bits()),
                master_level_dbfs_bits: AtomicU32::new(f32::NEG_INFINITY.to_bits()),
                master_level_l_dbfs_bits: AtomicU32::new(f32::NEG_INFINITY.to_bits()),
                master_level_r_dbfs_bits: AtomicU32::new(f32::NEG_INFINITY.to_bits()),
                master_level_lufs_bits: AtomicU32::new(f32::NEG_INFINITY.to_bits()),
                master_level_dba_bits: AtomicU32::new(f32::NEG_INFINITY.to_bits()),
                master_effects: EffectChain::new(),
                automation_tracks: Published::new(Vec::new()),
                midi_automation: Published::new(Vec::new()),
                pending_seek: AtomicU64::new(NO_SEEK),
                preview: PreviewPlayer::new(),
                metronome_enabled: AtomicBool::new(false),
                count_in_target_samples: AtomicU32::new(0),
                count_in_elapsed_samples: AtomicU32::new(0),
                count_in_finished: AtomicBool::new(false),
                routing_scratch: Mutex::new(RoutingScratch::new()),
                metronome: Mutex::new(Metronome::new()),
            }
        }

        /// Renders one 256-frame stereo block and returns it.
        fn render_block(&self) -> Vec<f32> {
            self.render_frames(256)
        }

        /// Renders one `frames`-frame stereo block and returns it.
        fn render_frames(&self, frames: usize) -> Vec<f32> {
            // The routing scratch and metronome persist across calls, as in
            // the real callback (see the fields).
            let mut scratch = BlockScratch::new(frames);
            let mut routing = self.routing_scratch.lock_ignore_poison();
            let mut metronome = self.metronome.lock_ignore_poison();
            std::mem::swap(&mut scratch.callback.routing, &mut routing);
            std::mem::swap(&mut scratch.callback.metronome, &mut metronome);
            self.render_into(&mut scratch);
            std::mem::swap(&mut scratch.callback.routing, &mut routing);
            std::mem::swap(&mut scratch.callback.metronome, &mut metronome);
            scratch.output
        }

        /// Renders one block into `scratch.output`, reusing every buffer
        /// in `scratch`, as the real callback does across blocks: once
        /// they have grown, this allocates nothing.
        fn render_into(&self, scratch: &mut BlockScratch) {
            scratch.output.fill(0.0);
            let mut output = std::mem::take(&mut scratch.output);
            self.mix_block(&mut output, scratch);
            scratch.output = output;
        }

        /// One `mix_callback` call into `output`, with `scratch`'s buffers
        /// (its own `output` unused).
        fn mix_block(&self, output: &mut [f32], scratch: &mut BlockScratch) {
            crate::lock::as_audio_thread(|| self.mix_into(output, scratch));
        }

        fn mix_into(&self, output: &mut [f32], scratch: &mut BlockScratch) {
            mix_callback(
                output,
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
                &self.master_level_l_dbfs_bits,
                &self.master_level_r_dbfs_bits,
                &self.master_level_lufs_bits,
                &self.master_level_dba_bits,
                &self.tracks,
                &self.master_effects,
                &mut scratch.callback.track,
                &mut scratch.callback.sidechain,
                &mut scratch.callback.input,
                &mut scratch.callback.routing,
                &mut scratch.callback.a_weighting,
                &mut scratch.callback.k_weighting,
                &mut scratch.callback.oversamplers,
                &self.cpu_load,
                &self.dropouts,
                &self.reset_generation,
                &self.automation_tracks,
                &self.midi_automation,
                &self.pending_seek,
                &self.preview,
                &self.metronome_enabled,
                &self.count_in_target_samples,
                &self.count_in_elapsed_samples,
                &self.count_in_finished,
                &mut scratch.callback.metronome,
            );
        }

        /// What `AudioEngine::collect_retired` does, for the harness.
        fn collect_retired(&self) {
            self.tracks.collect_retired();
            self.tracks
                .with_published(|tracks| tracks.iter().for_each(|t| t.collect_retired()));
            self.automation_tracks.collect_retired();
            self.midi_automation.collect_retired();
            self.preview.collect_retired();
        }
    }

    /// The real callback's persistent state (`CallbackScratch`, built
    /// the same way `build_stream` builds it) plus an output buffer, for
    /// `MixHarness::render_into`.
    struct BlockScratch {
        output: Vec<f32>,
        callback: CallbackScratch,
    }

    impl BlockScratch {
        fn new(frames: usize) -> Self {
            Self {
                output: vec![0.0f32; frames * 2],
                callback: CallbackScratch::new(2, 48_000),
            }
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

    /// What `SpyInstrument` saw, in call order.
    #[derive(Clone, Debug, PartialEq)]
    enum Spied {
        On(u8),
        Off(u8),
        Reset,
        Render(std::thread::ThreadId),
        Cc(u8, u8),
        Bend(u16),
    }

    /// Records every call; `note_on`/`note_off` also cover the `_at`
    /// variants through `Instrument`'s defaults.
    struct SpyInstrument {
        calls: Arc<Mutex<Vec<Spied>>>,
    }
    impl Instrument for SpyInstrument {
        fn note_on(&mut self, note: u8, _velocity: u8) {
            self.calls.lock_ignore_poison().push(Spied::On(note));
        }
        fn note_off(&mut self, note: u8) {
            self.calls.lock_ignore_poison().push(Spied::Off(note));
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
            self.calls
                .lock_ignore_poison()
                .push(Spied::Render(std::thread::current().id()));
        }
        fn reset(&mut self) {
            self.calls.lock_ignore_poison().push(Spied::Reset);
        }
        fn control_change(&mut self, cc: u8, value: u8) {
            self.calls.lock_ignore_poison().push(Spied::Cc(cc, value));
        }
        fn pitch_bend(&mut self, value_14bit: u16) {
            self.calls
                .lock_ignore_poison()
                .push(Spied::Bend(value_14bit));
        }
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }

    fn spy_track(id: u64) -> (Arc<TrackHandle>, Arc<Mutex<Vec<Spied>>>) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let track = TrackHandle::new(id);
        track.set_instrument(Some(Box::new(SpyInstrument {
            calls: calls.clone(),
        })));
        (track, calls)
    }

    /// `calls` without the renders, for asserting on note traffic.
    fn notes_and_resets(calls: &Mutex<Vec<Spied>>) -> Vec<Spied> {
        calls
            .lock_ignore_poison()
            .iter()
            .filter(|c| !matches!(c, Spied::Render(_)))
            .cloned()
            .collect()
    }

    /// A Stop (as `AudioEngine::stop` does it: transport stopped, playhead
    /// back to 0, generation bumped) resets on the audio thread in the next
    /// block: one `reset`, a note-off for every sounding pitch (clip notes
    /// and a held live key), every deadline cleared. Playing again from 0
    /// then attacks each clip note exactly once.
    #[test]
    fn a_stop_resets_every_instrument_on_the_next_block() {
        let (track, calls) = spy_track(1);
        track.set_midi_notes(vec![
            PlacedMidiNote {
                note: 60,
                start_beat: 0.0,
                length_beats: 3.0,
                velocity: 100,
            },
            PlacedMidiNote {
                note: 64,
                start_beat: 0.0,
                length_beats: 3.0,
                velocity: 100,
            },
        ]);
        let harness = MixHarness::new(vec![track.clone()]);
        harness.playing.store(true, Ordering::Relaxed);
        harness.render_block();
        track.note_on(70, 100);
        harness.render_block();
        assert_eq!(
            notes_and_resets(&calls),
            vec![Spied::On(60), Spied::On(64), Spied::On(70)]
        );
        calls.lock_ignore_poison().clear();

        harness.playing.store(false, Ordering::Relaxed);
        harness.playhead_samples.store(0, Ordering::Relaxed);
        harness.reset_generation.fetch_add(1, Ordering::Release);
        harness.render_block();
        assert_eq!(
            notes_and_resets(&calls),
            vec![Spied::Reset, Spied::Off(60), Spied::Off(64), Spied::Off(70)]
        );
        assert_eq!(track.reset_applied.load(Ordering::Relaxed), 1);
        for pitch in [60, 64, 70] {
            assert!(!track.is_note_active(pitch));
            assert_eq!(track.scheduled_note_off_sample(pitch), i64::MAX);
        }

        calls.lock_ignore_poison().clear();
        harness.playing.store(true, Ordering::Relaxed);
        for _ in 0..20 {
            harness.render_block();
        }
        let calls = notes_and_resets(&calls);
        for pitch in [60, 64] {
            let ons = calls.iter().filter(|c| **c == Spied::On(pitch)).count();
            assert_eq!(
                ons, 1,
                "exactly one attack of {pitch} after Stop: {calls:?}"
            );
        }
    }

    /// A clip-bound lane on track 1 from `(beat, percent)` points.
    fn midi_lane(
        target: crate::piano_roll::MidiAutomationTarget,
        points: &[(f32, f32)],
    ) -> crate::automation::PlacedMidiAutomation {
        let last = points.last().expect("points").0;
        crate::automation::PlacedMidiAutomation {
            track_id: 1,
            target,
            track: crate::automation::PlacedAutomationTrack {
                target: None,
                clips: vec![crate::automation::PlacedAutomationClip {
                    start_beats: 0.0,
                    length_beats: last,
                    points: points
                        .iter()
                        .enumerate()
                        .map(
                            |(i, &(time_beats, value))| crate::automation::AutomationPoint {
                                id: i as u64 + 1,
                                time_beats,
                                value,
                                tension: 0.0,
                            },
                        )
                        .collect(),
                }],
            },
        }
    }

    /// Just the controller traffic `SpyInstrument` saw.
    fn controllers(calls: &Mutex<Vec<Spied>>) -> Vec<Spied> {
        calls
            .lock_ignore_poison()
            .iter()
            .filter(|c| matches!(c, Spied::Cc(..) | Spied::Bend(_)))
            .cloned()
            .collect()
    }

    /// A flat clip-bound lane sends its value once, not every block; a
    /// seek, a loop wrap, a Stop and a new instrument each re-send it once.
    #[test]
    fn clip_bound_automation_sends_only_on_change_seek_wrap_reset_or_new_instrument() {
        use crate::piano_roll::MidiAutomationTarget;
        let (track, calls) = spy_track(1);
        let harness = MixHarness::new(vec![track.clone()]);
        harness
            .loop_length_beats_bits
            .store(4.0f32.to_bits(), Ordering::Relaxed);
        harness.midi_automation.publish(vec![
            midi_lane(MidiAutomationTarget::Cc(74), &[(0.0, 100.0), (4.0, 100.0)]),
            midi_lane(MidiAutomationTarget::PitchBend, &[(0.0, 50.0), (4.0, 50.0)]),
        ]);
        harness.playing.store(true, Ordering::Relaxed);
        for _ in 0..20 {
            harness.render_block();
        }
        assert_eq!(
            controllers(&calls),
            vec![Spied::Cc(74, 127), Spied::Bend(8192)]
        );

        calls.lock_ignore_poison().clear();
        harness.pending_seek.store(1_000, Ordering::Relaxed);
        for _ in 0..5 {
            harness.render_block();
        }
        assert_eq!(
            controllers(&calls),
            vec![Spied::Cc(74, 127), Spied::Bend(8192)],
            "one re-send after a seek"
        );

        // 4 beats at 120 bpm = 96 000 samples: a block wrapping at 100
        // frames in, then the first block after it re-sends.
        calls.lock_ignore_poison().clear();
        harness
            .playhead_samples
            .store(96_000 - 100, Ordering::Relaxed);
        harness.render_block();
        assert_eq!(controllers(&calls), vec![], "the wrapping block itself");
        for _ in 0..5 {
            harness.render_block();
        }
        assert_eq!(
            controllers(&calls),
            vec![Spied::Cc(74, 127), Spied::Bend(8192)],
            "one re-send after a loop wrap"
        );

        // Stop resets the instrument; playing again re-sends.
        calls.lock_ignore_poison().clear();
        harness.playing.store(false, Ordering::Relaxed);
        harness.reset_generation.fetch_add(1, Ordering::Release);
        harness.render_block();
        harness.playing.store(true, Ordering::Relaxed);
        for _ in 0..5 {
            harness.render_block();
        }
        assert_eq!(
            controllers(&calls),
            vec![Spied::Cc(74, 127), Spied::Bend(8192)],
            "one re-send after a Stop"
        );

        let fresh = Arc::new(Mutex::new(Vec::new()));
        track.set_instrument(Some(Box::new(SpyInstrument {
            calls: fresh.clone(),
        })));
        for _ in 0..5 {
            harness.render_block();
        }
        assert_eq!(
            controllers(&fresh),
            vec![Spied::Cc(74, 127), Spied::Bend(8192)],
            "a new instrument gets the current values"
        );
    }

    /// A live CC 1 / pitch bend takes that controller over from the
    /// clip's lane for the rest of the pass: the lane stays quiet on it,
    /// other lanes and other live CCs carry on, and after the wrap the
    /// lane sends its current value again.
    #[test]
    fn a_live_controller_silences_its_clip_lane_until_the_wrap() {
        use crate::piano_roll::MidiAutomationTarget;
        let (track, calls) = spy_track(1);
        let harness = MixHarness::new(vec![track.clone()]);
        harness
            .loop_length_beats_bits
            .store(4.0f32.to_bits(), Ordering::Relaxed);
        harness.midi_automation.publish(vec![
            midi_lane(
                MidiAutomationTarget::ModWheel,
                &[(0.0, 100.0), (4.0, 100.0)],
            ),
            midi_lane(MidiAutomationTarget::PitchBend, &[(0.0, 75.0), (4.0, 75.0)]),
            // Moving, so it keeps sending while the others are overridden.
            midi_lane(MidiAutomationTarget::Cc(74), &[(0.0, 0.0), (4.0, 100.0)]),
        ]);
        harness.playing.store(true, Ordering::Relaxed);
        harness.render_block();
        let bend = controller_slot(MidiAutomationTarget::PitchBend, 75.0).1;
        let lane_sends = |calls: &Mutex<Vec<Spied>>| {
            let all = controllers(calls);
            (
                all.iter().filter(|c| **c == Spied::Cc(1, 127)).count(),
                all.iter().filter(|c| **c == Spied::Bend(bend)).count(),
                all.iter().filter(|c| matches!(c, Spied::Cc(74, _))).count(),
            )
        };
        assert_eq!(lane_sends(&calls), (1, 1, 1));

        calls.lock_ignore_poison().clear();
        track.control_change(1, 20);
        track.pitch_bend(1000);
        track.control_change(7, 90);
        for _ in 0..100 {
            harness.render_block();
        }
        let seen = controllers(&calls);
        let not_cc74: Vec<_> = seen
            .iter()
            .filter(|c| !matches!(c, Spied::Cc(74, _)))
            .cloned()
            .collect();
        assert_eq!(
            &not_cc74[..3],
            &[Spied::Cc(1, 20), Spied::Bend(1000), Spied::Cc(7, 90)],
            "the live values reach the instrument"
        );
        let (mod_wheel, pitch, cc74) = lane_sends(&calls);
        assert_eq!((mod_wheel, pitch), (0, 0), "no lane re-send: {seen:?}");
        assert!(cc74 > 10, "CC74's lane keeps sending, got {cc74}");

        calls.lock_ignore_poison().clear();
        harness
            .playhead_samples
            .store(FOUR_BEAT_LOOP_SAMPLES - 100, Ordering::Relaxed);
        for _ in 0..5 {
            harness.render_block();
        }
        // The wrap block itself may send too (the live CC left the lane's
        // cache empty), then the first block of the new pass re-sends.
        let (mod_wheel, pitch, _) = lane_sends(&calls);
        assert!(mod_wheel >= 1 && pitch >= 1, "the wrap hands both back");
        let last_mod_wheel = controllers(&calls)
            .into_iter()
            .rfind(|c| matches!(c, Spied::Cc(1, _)));
        assert_eq!(last_mod_wheel, Some(Spied::Cc(1, 127)));
    }

    /// A moving lane still sends every change, and only changes: a ramp
    /// from 0 to 100% over 4 beats (96 000 samples) crosses each of the 128
    /// CC values once, so 375 blocks of 256 send at most 128 messages, each
    /// different from the previous.
    #[test]
    fn clip_bound_automation_sends_every_change_of_a_ramp() {
        use crate::piano_roll::MidiAutomationTarget;
        let (track, calls) = spy_track(1);
        let harness = MixHarness::new(vec![track]);
        harness
            .loop_length_beats_bits
            .store(8.0f32.to_bits(), Ordering::Relaxed);
        harness.midi_automation.publish(vec![midi_lane(
            MidiAutomationTarget::ModWheel,
            &[(0.0, 0.0), (4.0, 100.0)],
        )]);
        harness.playing.store(true, Ordering::Relaxed);
        for _ in 0..(96_000 / 256) {
            harness.render_block();
        }
        let values: Vec<u8> = controllers(&calls)
            .into_iter()
            .map(|c| match c {
                Spied::Cc(1, v) => v,
                other => panic!("unexpected {other:?}"),
            })
            .collect();
        assert!(
            values.len() > 100 && values.len() <= 128,
            "{} sends",
            values.len()
        );
        assert!(
            values.windows(2).all(|w| w[1] > w[0]),
            "strictly rising: {values:?}"
        );
        assert_eq!(values[0], 0);
        assert!(*values.last().unwrap() >= 126);
    }

    #[test]
    fn muted_and_instrument_less_tracks_acknowledge_a_reset_in_one_block() {
        let (muted, calls) = spy_track(1);
        muted.set_muted(true);
        let bus = TrackHandle::new(2);
        let harness = MixHarness::new(vec![muted.clone(), bus.clone()]);
        harness.reset_generation.store(3, Ordering::Release);
        harness.render_block();
        assert_eq!(muted.reset_applied.load(Ordering::Relaxed), 3);
        assert_eq!(bus.reset_applied.load(Ordering::Relaxed), 3);
        assert_eq!(notes_and_resets(&calls), vec![Spied::Reset]);
    }

    #[test]
    fn a_busy_instrument_acknowledges_the_reset_on_a_later_block() {
        let (track, calls) = spy_track(1);
        let harness = MixHarness::new(vec![track.clone()]);
        harness.reset_generation.store(1, Ordering::Release);
        {
            let _busy = track.instrument.lock_for_test();
            harness.render_block();
        }
        assert_eq!(track.reset_applied.load(Ordering::Relaxed), 0);
        harness.render_block();
        assert_eq!(track.reset_applied.load(Ordering::Relaxed), 1);
        assert_eq!(notes_and_resets(&calls), vec![Spied::Reset]);
    }

    #[test]
    fn waiting_for_acks_returns_nothing_while_the_callback_runs() {
        let (track, _calls) = spy_track(1);
        let harness = Arc::new(MixHarness::new(vec![track.clone()]));
        let heartbeat = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let callback = {
            let (harness, heartbeat, stop) = (harness.clone(), heartbeat.clone(), stop.clone());
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    heartbeat.fetch_add(1, Ordering::Relaxed);
                    harness.render_block();
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
            })
        };
        harness.reset_generation.fetch_add(1, Ordering::Release);
        let left = wait_for_reset_acks(
            std::slice::from_ref(&track),
            1,
            &heartbeat,
            std::time::Duration::from_secs(2),
        );
        stop.store(true, Ordering::Relaxed);
        callback.join().unwrap();
        assert!(left.is_empty());
    }

    #[test]
    fn waiting_for_acks_gives_up_early_on_a_dead_stream() {
        let (track, _calls) = spy_track(1);
        let heartbeat = AtomicU64::new(0);
        let start = std::time::Instant::now();
        let left = wait_for_reset_acks(
            std::slice::from_ref(&track),
            1,
            &heartbeat,
            std::time::Duration::from_secs(2),
        );
        assert_eq!(left.len(), 1);
        assert!(start.elapsed() < std::time::Duration::from_millis(500));
    }

    #[test]
    fn reset_offline_resets_and_renders_once_off_the_calling_thread() {
        let (track, calls) = spy_track(1);
        track.note_on(60, 100);
        track.reset_offline(48_000);
        let calls = calls.lock_ignore_poison().clone();
        assert_eq!(&calls[..2], &[Spied::Reset, Spied::Off(60)]);
        assert_eq!(calls.len(), 3);
        let Spied::Render(thread) = calls[2] else {
            panic!("expected one render last, got {calls:?}");
        };
        assert_ne!(
            thread,
            std::thread::current().id(),
            "rendered on a helper thread"
        );
        assert!(!track.is_note_active(60));
    }

    /// `OffsetTrackingInstrument`'s shared event log.
    type NoteEvents = Arc<Mutex<Vec<(u8, bool, u32)>>>;

    /// A 2-beat loop at 120 BPM / 48 kHz is 48 000 samples. Note A (60)
    /// starts the loop; note B (64) starts at beat 1.5 and runs past the
    /// loop end. The harness starts at `playhead` with a 4-beat loop, so a
    /// first 512-frame block (events discarded) catches B up and it is
    /// sounding; then the loop is set to 2 beats.
    fn loop_wrap_setup(playhead: u64) -> (MixHarness, NoteEvents) {
        let events = Arc::new(Mutex::new(Vec::new()));
        let track = TrackHandle::new(1);
        track.set_instrument(Some(Box::new(OffsetTrackingInstrument {
            events: events.clone(),
        })));
        track.set_midi_notes(vec![
            PlacedMidiNote {
                note: 60,
                start_beat: 0.0,
                length_beats: 0.5,
                velocity: 100,
            },
            PlacedMidiNote {
                note: 64,
                start_beat: 1.5,
                length_beats: 1.0,
                velocity: 100,
            },
        ]);
        let harness = MixHarness::new(vec![track]);
        harness
            .loop_length_beats_bits
            .store(4.0f32.to_bits(), Ordering::Relaxed);
        harness.playing.store(true, Ordering::Relaxed);
        harness.playhead_samples.store(playhead, Ordering::Relaxed);
        harness.render_frames(512);
        assert_eq!(
            *events.lock_ignore_poison(),
            vec![(64, true, 0)],
            "setup: B is caught up and sounding"
        );
        events.lock_ignore_poison().clear();
        harness
            .loop_length_beats_bits
            .store(2.0f32.to_bits(), Ordering::Relaxed);
        (harness, events)
    }

    /// Renders `blocks` more 512-frame blocks and returns how often note A
    /// started.
    fn onsets_of_a_over(
        harness: &MixHarness,
        events: &Mutex<Vec<(u8, bool, u32)>>,
        blocks: usize,
    ) -> usize {
        events.lock_ignore_poison().clear();
        for _ in 0..blocks {
            harness.render_frames(512);
        }
        let events = events.lock_ignore_poison();
        events.iter().filter(|e| e.0 == 60 && e.1).count()
    }

    #[test]
    fn a_mid_block_wrap_cuts_clip_notes_and_restarts_at_the_exact_frame() {
        // Block 1 is [47288, 47800); the wrap block [47800, 48312) wraps at 200.
        let (harness, events) = loop_wrap_setup(48_000 - 200 - 512);
        harness.render_frames(512);
        assert_eq!(
            *events.lock_ignore_poison(),
            vec![(64, false, 200), (60, true, 200)]
        );
        assert_eq!(harness.playhead_samples.load(Ordering::Relaxed), 312);
        assert_eq!(
            onsets_of_a_over(&harness, &events, 50),
            0,
            "no second attack of A"
        );
    }

    #[test]
    fn a_block_ending_exactly_on_the_loop_end_wraps_at_the_next_block_start() {
        // Block 2 is [47488, 48000): no wrap inside it.
        let (harness, events) = loop_wrap_setup(48_000 - 1024);
        harness.render_frames(512);
        assert_eq!(*events.lock_ignore_poison(), vec![]);
        assert_eq!(harness.playhead_samples.load(Ordering::Relaxed), 48_000);
        harness.render_frames(512);
        assert_eq!(
            *events.lock_ignore_poison(),
            vec![(64, false, 0), (60, true, 0)]
        );
        assert_eq!(harness.playhead_samples.load(Ordering::Relaxed), 512);
        assert_eq!(
            onsets_of_a_over(&harness, &events, 50),
            0,
            "no second attack of A"
        );
    }

    #[test]
    fn a_loop_shortened_behind_the_playhead_cuts_at_offset_0_and_plays_from_0() {
        // 50 000 is inside the 4-beat loop, past the 2-beat one.
        let (harness, events) = loop_wrap_setup(50_000 - 512);
        harness.render_frames(512);
        assert_eq!(
            *events.lock_ignore_poison(),
            vec![(64, false, 0), (60, true, 0)]
        );
        assert_eq!(harness.playhead_samples.load(Ordering::Relaxed), 512);
        assert_eq!(
            onsets_of_a_over(&harness, &events, 50),
            0,
            "no second attack of A"
        );
    }

    #[test]
    fn a_held_live_key_keeps_sounding_across_the_wrap() {
        let (harness, events) = loop_wrap_setup(48_000 - 200 - 512);
        harness
            .tracks
            .with_published(|t| t[0].clone())
            .note_on(70, 100);
        harness.render_frames(512);
        let events = events.lock_ignore_poison();
        // At whatever offset its arrival gives (step 5.3's one-block delay).
        assert!(
            events.iter().any(|e| e.0 == 70 && e.1),
            "the live key was delivered"
        );
        assert!(
            !events.iter().any(|e| e.0 == 70 && !e.1),
            "the wrap must not cut a held live key: {events:?}"
        );
        assert!(harness
            .tracks
            .with_published(|t| t[0].clone())
            .is_note_active(70));
    }

    #[test]
    fn loop_wrap_offset_covers_every_case() {
        assert_eq!(loop_wrap_offset(0, 512, 48_000), None);
        assert_eq!(
            loop_wrap_offset(47_488, 512, 48_000),
            None,
            "ends exactly on the loop end"
        );
        assert_eq!(loop_wrap_offset(47_800, 512, 48_000), Some(200));
        assert_eq!(loop_wrap_offset(48_000, 512, 48_000), Some(0));
        assert_eq!(
            loop_wrap_offset(60_000, 512, 48_000),
            Some(0),
            "shortened loop"
        );
        assert_eq!(loop_wrap_offset(47_999, 512, 48_000), Some(1));
        assert_eq!(loop_wrap_offset(123, 512, 0), None, "no loop");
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

    /// A fixed-tone stand-in for a real Pulse capture, for the input-
    /// mixing test below: no rings, no thread, just a constant value on
    /// every `pop_monitor_stereo`.
    struct ToneCapture {
        level: f32,
    }
    impl crate::audio_input::InputCapture for ToneCapture {
        fn pop_monitor_stereo(&self, out: &mut [f32]) -> usize {
            out.fill(self.level);
            out.len() / 2
        }
        fn pop_take(&self, _out: &mut [f32]) -> usize {
            0
        }
        fn set_recording(&self, _recording: bool) {}
        fn peak(&self) -> f32 {
            self.level
        }
        fn latency_frames(&self) -> u32 {
            0
        }
        fn underruns(&self) -> u32 {
            0
        }
        fn is_alive(&self) -> bool {
            true
        }
    }

    /// A Recording track's bound input (`TrackHandle::input`) is a live
    /// signal path, distinct from its Sampler-driven clip playback: even
    /// with the transport stopped and no clips placed, a bound track's
    /// live input must still reach Master (this is the "monitor" a
    /// Recording track's input knob shows a VU meter for).
    #[test]
    fn a_bound_track_s_live_input_reaches_master() {
        let track = TrackHandle::new(1);
        track.set_input_gain(100.0);
        track.set_input(Some(Arc::new(ToneCapture { level: 0.25 })));
        track.set_routes_to_master(true);
        let harness = MixHarness::new(vec![track]);
        // No playback at all -- this is monitoring, not clip playback.
        harness.playing.store(false, Ordering::Relaxed);
        let output = harness.render_block();
        assert!(
            output.iter().any(|&s| s.abs() > 0.01),
            "a bound track's live input should reach master even while stopped, got silence"
        );
    }

    /// Muting a bound track silences its live input exactly like
    /// everything else on it -- the monitor "switch" is just mute, per
    /// `plans/20260919.AudioInput.md`.
    #[test]
    fn muting_a_bound_track_silences_its_live_input() {
        let track = TrackHandle::new(1);
        track.set_input_gain(100.0);
        track.set_input(Some(Arc::new(ToneCapture { level: 0.25 })));
        track.set_routes_to_master(true);
        track.set_muted(true);
        let harness = MixHarness::new(vec![track]);
        let output = harness.render_block();
        assert!(
            output.iter().all(|&s| s.abs() < 1e-6),
            "a muted bound track's live input must not reach master"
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

    /// `level_l_dbfs`/`level_r_dbfs` feed the Mixer's Pan/Gain VU meters
    /// (see their own doc comment) and must read each channel
    /// independently, not one combined peak: a hard-panned track should
    /// leave the opposite channel reading genuine silence.
    #[test]
    fn post_fader_metering_is_split_by_channel() {
        let track = TrackHandle::new(1);
        track.set_instrument(Some(Box::new(ConstantInstrument)));
        track.set_input_gain(100.0);
        track.set_output_gain(100.0);
        track.set_pan(0.0); // hard left
        let harness = MixHarness::new(vec![track.clone()]);
        harness.render_block(); // let the fader/pan ramp settle
        harness.render_block();
        assert!(
            track.level_l_dbfs() > -1.0,
            "hard-left pan should read loud on the left channel, got {}",
            track.level_l_dbfs()
        );
        assert_eq!(
            track.level_r_dbfs(),
            f32::NEG_INFINITY,
            "hard-left pan should leave the right channel silent, got {}",
            track.level_r_dbfs()
        );

        track.set_pan(100.0); // hard right
        harness.render_block();
        harness.render_block();
        assert_eq!(
            track.level_l_dbfs(),
            f32::NEG_INFINITY,
            "hard-right pan should leave the left channel silent, got {}",
            track.level_l_dbfs()
        );
        assert!(
            track.level_r_dbfs() > -1.0,
            "hard-right pan should read loud on the right channel, got {}",
            track.level_r_dbfs()
        );
    }

    /// `master_level_l_dbfs`/`master_level_r_dbfs` feed the Mixer's
    /// Master Pan/Gain VU discs the same way the per-track ones do --
    /// same split-by-channel guarantee, this time driven by Master's own
    /// Pan knob rather than a track's.
    #[test]
    fn master_post_clip_metering_is_split_by_channel() {
        let track = TrackHandle::new(1);
        track.set_instrument(Some(Box::new(ConstantInstrument)));
        track.set_input_gain(100.0);
        track.set_output_gain(100.0);
        // Centered track pan: both channels reach Master with equal
        // content, so Master's own hard pan below is what creates the
        // left/right difference this test checks.
        track.set_pan(crate::DEFAULT_PAN);
        let harness = MixHarness::new(vec![track]);
        harness
            .master_pan_bits
            .store(0f32.to_bits(), Ordering::Relaxed); // hard left
        harness.render_block(); // let the master-pan ramp settle
        harness.render_block();
        let left = load_f32(&harness.master_level_l_dbfs_bits);
        let right = load_f32(&harness.master_level_r_dbfs_bits);
        // -10dB, not 0dB: the centered track pan's own equal-power law
        // already costs the surviving channel ~-3dB before Master's hard
        // pan (which, being fully to one side, costs it nothing further)
        // -- well clear of both silence and of a tight 0dB bound.
        assert!(
            left > -10.0,
            "hard-left master pan should read loud on the left channel, got {left}"
        );
        assert_eq!(
            right,
            f32::NEG_INFINITY,
            "hard-left master pan should leave the right channel silent, got {right}"
        );

        harness
            .master_pan_bits
            .store(100f32.to_bits(), Ordering::Relaxed); // hard right
        harness.render_block();
        harness.render_block();
        let left2 = load_f32(&harness.master_level_l_dbfs_bits);
        let right2 = load_f32(&harness.master_level_r_dbfs_bits);
        assert_eq!(
            left2,
            f32::NEG_INFINITY,
            "hard-right master pan should leave the left channel silent, got {left2}"
        );
        assert!(
            right2 > -10.0,
            "hard-right master pan should read loud on the right channel, got {right2}"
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
            harness.tracks.current_is_poisoned(),
            "the panic should have poisoned the track list's mutex"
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
        // 1-to-N: routed to master and a bus at once must reach both.
        let source = TrackHandle::new(0);
        source.set_instrument(Some(Box::new(ConstantInstrument)));
        source.set_input_gain(100.0);
        source.set_output_gain(100.0);
        source.set_pan(50.0);

        let bus = TrackHandle::new(0);
        bus.set_input_gain(100.0);
        bus.set_output_gain(100.0);
        bus.set_pan(50.0);
        // A distinctive bus gain so its contribution is distinguishable.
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

    /// Starting or seeking into the middle of a note must still trigger
    /// it (`catch_up_onset`).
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
        // The harness doesn't advance the playhead; simulate one block.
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
        // A zero edge gain is real attenuation.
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
        // Each connection into a bus carries its own gain.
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
        // Two full-gain sources sum past ±1.0 pre-clip.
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

    /// The loop must wrap at `loop_length_beats_bits`, not a fixed span.
    #[test]
    fn playback_wraps_at_the_custom_loop_length_not_the_old_fixed_span() {
        // 120 BPM: a 2-beat loop is 48000 samples.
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

    /// An Automation track holding `track_id`'s Volume at `percent` for 100
    /// beats.
    fn volume_automation(track_id: u64, percent: f32) -> crate::automation::PlacedAutomationTrack {
        let point = |id, time_beats| crate::automation::AutomationPoint {
            id,
            time_beats,
            value: percent,
            tension: 0.0,
        };
        crate::automation::PlacedAutomationTrack {
            target: Some(crate::parameters::ParameterId::PluginParam(
                crate::parameters::ParameterOwner::TrackStrip(track_id),
                0,
            )),
            clips: vec![crate::automation::PlacedAutomationClip {
                start_beats: 0.0,
                length_beats: 100.0,
                points: vec![point(1, 0.0), point(2, 100.0)],
            }],
        }
    }

    /// 4 beats at 120 bpm / 48 kHz: the harness's loop in the override
    /// tests below.
    const FOUR_BEAT_LOOP_SAMPLES: u64 = 96_000;

    /// A harness playing a 4-beat loop from 0, with track 1's Volume held
    /// at 80% by automation.
    fn volume_automated_harness() -> (Arc<TrackHandle>, MixHarness) {
        let track = TrackHandle::new(1);
        let harness = MixHarness::new(vec![track.clone()]);
        harness
            .loop_length_beats_bits
            .store(4.0f32.to_bits(), Ordering::Relaxed);
        harness
            .automation_tracks
            .publish(vec![volume_automation(1, 80.0)]);
        harness.playing.store(true, Ordering::Relaxed);
        (track, harness)
    }

    fn automated_volume() -> f32 {
        80.0 / 100.0 * crate::VOLUME_MAX
    }

    /// The user's value wins over automation from the first touch to the
    /// end of the pass, not just while the knob is held; the loop, a Stop
    /// and a fresh Play each hand the parameter back.
    #[test]
    fn a_user_override_lasts_the_rest_of_the_pass() {
        let (track, harness) = volume_automated_harness();
        harness.render_block();
        assert!((track.output_gain() - automated_volume()).abs() < 0.01);

        // A drag: pressed, moved, released. Automation stays off it for
        // the rest of the pass, well after the release.
        track.set_volume_user_controlled(true);
        track.set_output_gain(30.0);
        harness.render_block();
        track.set_volume_user_controlled(false);
        for _ in 0..50 {
            harness.render_block();
        }
        assert_eq!(track.output_gain(), 30.0, "released, still the user's");
        assert!(track.volume_control.is_automation_overridden());

        // The loop wraps: automation drives it again from the wrap block.
        harness
            .playhead_samples
            .store(FOUR_BEAT_LOOP_SAMPLES - 100, Ordering::Relaxed);
        harness.render_block();
        assert!(!track.volume_control.is_automation_overridden());
        assert!((track.output_gain() - automated_volume()).abs() < 0.01);

        // A scroll or typed value (a plain widget edit, no drag) latches
        // too; Stop then Play hands it back.
        crate::parameters::apply_user_edit(&track.volume_control, 30.0);
        let _ = crate::parameters::take_pending_touch();
        for _ in 0..5 {
            harness.render_block();
        }
        assert_eq!(track.output_gain(), 30.0);
        harness.playing.store(false, Ordering::Relaxed);
        harness.pending_seek.store(0, Ordering::Relaxed);
        harness.reset_generation.fetch_add(1, Ordering::Release);
        harness.render_block();
        assert!(!track.volume_control.is_automation_overridden(), "Stop");
        harness.playing.store(true, Ordering::Relaxed);
        harness.render_block();
        assert!((track.output_gain() - automated_volume()).abs() < 0.01);

        // A tweak while stopped doesn't carry into the next Play.
        harness.playing.store(false, Ordering::Relaxed);
        harness.reset_generation.fetch_add(1, Ordering::Release);
        harness.render_block();
        track.set_volume_user_controlled(true);
        track.set_output_gain(30.0);
        track.set_volume_user_controlled(false);
        harness.render_block();
        assert_eq!(track.output_gain(), 30.0);
        harness.playing.store(true, Ordering::Relaxed);
        harness.render_block();
        assert!((track.output_gain() - automated_volume()).abs() < 0.01);
    }

    /// A stream rebuild (buffer size change, watchdog) hands the callback a
    /// fresh `RoutingScratch`; seeded as `build_stream` does, it continues
    /// the transport rather than reading as a fresh Play, so an override
    /// survives. Unseeded, the same rebuild would end it.
    #[test]
    fn a_stream_rebuild_keeps_user_overrides() {
        let (track, harness) = volume_automated_harness();
        harness.reset_generation.fetch_add(1, Ordering::Release); // an earlier Stop
        harness.render_block();
        crate::parameters::apply_user_edit(&track.volume_control, 30.0);
        let _ = crate::parameters::take_pending_touch();
        harness.render_block();
        assert_eq!(track.output_gain(), 30.0);

        let rebuild = |seeded: bool| {
            let mut fresh = RoutingScratch::new();
            if seeded {
                fresh.continue_transport(
                    harness.playing.load(Ordering::Acquire),
                    harness.reset_generation.load(Ordering::Acquire),
                );
            }
            *harness.routing_scratch.lock_ignore_poison() = fresh;
            harness.render_block();
        };
        rebuild(true);
        assert_eq!(track.output_gain(), 30.0, "kept across a rebuild");
        assert!(track.volume_control.is_automation_overridden());

        rebuild(false);
        assert!(
            !track.volume_control.is_automation_overridden(),
            "an unseeded scratch reads as a fresh Play"
        );
    }

    /// A drag held across the loop wrap stays the user's through it, and
    /// its release latches the new pass.
    #[test]
    fn a_drag_held_across_the_wrap_owns_the_new_pass_after_release() {
        let (track, harness) = volume_automated_harness();
        harness.render_block();
        track.set_volume_user_controlled(true);
        track.set_output_gain(30.0);
        harness
            .playhead_samples
            .store(FOUR_BEAT_LOOP_SAMPLES - 100, Ordering::Relaxed);
        for _ in 0..5 {
            harness.render_block(); // the wrap, then the new pass
        }
        assert_eq!(track.output_gain(), 30.0, "held through the wrap");

        track.set_volume_user_controlled(false);
        for _ in 0..50 {
            harness.render_block();
        }
        assert_eq!(track.output_gain(), 30.0, "released in the new pass");

        harness
            .playhead_samples
            .store(FOUR_BEAT_LOOP_SAMPLES - 100, Ordering::Relaxed);
        harness.render_block();
        assert!((track.output_gain() - automated_volume()).abs() < 0.01);
    }

    /// Proven with the `#[cfg(test)]` counting allocator, not by
    /// inspection. Every scratch buffer is built once outside the measured
    /// call, exactly like `build_stream`. Two routed tracks give the graph
    /// real data. The first call is a warm-up that lets every buffer grow.
    fn counter(harness: &MixHarness, name: &str) -> u64 {
        harness
            .dropouts
            .snapshot()
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| *v)
            .unwrap()
    }

    #[test]
    fn a_busy_instrument_counts_one_lost_instrument_block() {
        let track = TrackHandle::new(0);
        track.set_instrument(Some(Box::new(ConstantInstrument)));
        track.set_routes_to_master(true);
        let harness = MixHarness::new(vec![track.clone()]);
        harness.render_block();
        assert_eq!(dropout_total(&harness.dropouts.snapshot()), 0);

        let _busy = track.instrument.lock_for_test();
        harness.render_block();
        assert_eq!(counter(&harness, "lost_instrument_lock"), 1);
    }

    #[test]
    fn dropout_total_leaves_out_stream_errors_and_breakdown_lists_non_zero_ones() {
        let counters = DropoutCounters::default();
        counters.stream_errors.fetch_add(3, Ordering::Relaxed);
        counters.xruns.fetch_add(2, Ordering::Relaxed);
        counters.lost_effect_lock.fetch_add(1, Ordering::Relaxed);
        let snapshot = counters.snapshot();
        assert_eq!(dropout_total(&snapshot), 3);
        assert_eq!(
            dropout_breakdown(&snapshot),
            "xruns=2 stream_errors=3 lost_effect_lock=1"
        );
        counters.reset();
        assert_eq!(dropout_breakdown(&counters.snapshot()), "");
    }

    #[test]
    fn a_timeline_gap_needs_more_than_the_block_plus_its_tolerance() {
        use std::time::Duration;
        // 128 frames at 48 kHz = 2.667 ms; tolerance max(1 ms, 0.67 ms).
        assert!(!is_timeline_gap(Duration::from_micros(2_700), 128, 48_000));
        assert!(!is_timeline_gap(Duration::from_micros(3_600), 128, 48_000));
        assert!(is_timeline_gap(Duration::from_micros(3_700), 128, 48_000));
        // 2048 frames = 42.7 ms; tolerance a quarter block, 10.7 ms.
        assert!(!is_timeline_gap(Duration::from_millis(53), 2048, 48_000));
        assert!(is_timeline_gap(Duration::from_millis(54), 2048, 48_000));
    }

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
        // A note from before the loop end to past it, and one at the loop
        // start, so a wrap block cuts one and starts the other.
        source.set_midi_notes(vec![
            PlacedMidiNote {
                note: 60,
                start_beat: 0.0,
                length_beats: 0.5,
                velocity: 100,
            },
            PlacedMidiNote {
                note: 64,
                start_beat: 1.5,
                length_beats: 1.0,
                velocity: 100,
            },
        ]);

        let harness = MixHarness::new(vec![source, bus]);
        harness.playing.store(true, Ordering::Relaxed);
        harness
            .loop_length_beats_bits
            .store(2.0f32.to_bits(), Ordering::Relaxed);
        // Automation on the source's Volume and a clip-bound mod-wheel lane,
        // both overridden by the user below, so the measured wrap ends
        // live overrides.
        harness
            .automation_tracks
            .publish(vec![volume_automation(0, 80.0)]);
        let mut lane = midi_lane(
            crate::piano_roll::MidiAutomationTarget::ModWheel,
            &[(0.0, 100.0), (4.0, 100.0)],
        );
        lane.track_id = 0;
        harness.midi_automation.publish(vec![lane]);
        // 2 beats at 120 BPM / 48 kHz: each block below starts 100 samples
        // before the loop end, so it wraps.
        let before_loop_end = 48_000 - 100;
        harness
            .playhead_samples
            .store(before_loop_end, Ordering::Relaxed);

        let mut scratch = BlockScratch::new(256);
        let mut run_one_block = || harness.render_into(&mut scratch);

        run_one_block(); // warm-up: lets every scratch buffer grow once
        let source = harness.tracks.with_published(|t| t[0].clone());
        harness
            .playhead_samples
            .store(before_loop_end, Ordering::Relaxed);

        source.set_volume_user_controlled(true);
        source.set_volume_user_controlled(false);
        source.control_change(1, 20);
        assert!(source.volume_control.is_automation_overridden());

        let before = crate::alloc_tracking::thread_alloc_count();
        run_one_block(); // a loop wrap, ending both overrides
        let wrapped_to = harness.playhead_samples.load(Ordering::Relaxed);
        harness.reset_generation.fetch_add(1, Ordering::Release);
        run_one_block(); // a Stop's reset
                         // The dropout-counting path too: a busy instrument.
        {
            let _busy = source.instrument.lock_for_test();
            run_one_block();
        }
        let after = crate::alloc_tracking::thread_alloc_count();
        assert_eq!(before, after, "mix_callback should not allocate once every one of its own scratch buffers has already grown to fit");
        assert_eq!(wrapped_to, 256 - 100, "the measured block really wrapped");
        assert!(!source.volume_control.is_automation_overridden());
        assert_eq!(
            source.reset_applied.load(Ordering::Relaxed),
            1,
            "the measured window really reset"
        );
        assert_eq!(
            harness
                .dropouts
                .lost_instrument_lock
                .load(Ordering::Relaxed),
            1
        );
    }

    /// A tempo change mid-note used to leave the note stuck on: its end
    /// sample was recomputed each block from the live tempo, so a big
    /// tempo increase moved the end behind the playhead. The deadline is
    /// now frozen at onset time: the note must neither release early after
    /// the change nor stay stuck; it releases at its original deadline.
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
        // At 20bpm one beat is 144_000 samples: this note's frozen deadline.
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

        // ~99_840 samples in: sounding, deadline not reached.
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

        // 20 -> 300bpm: a live recompute would put the end at 9_600, behind
        // the playhead.
        harness
            .tempo_bpm_bits
            .store(300f32.to_bits(), Ordering::Relaxed);

        // Still short of the frozen deadline: no release yet.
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

    /// A no-op `Effect` so an `EffectSlot` can be built.
    struct NoopEffect;
    impl crate::effects::Effect for NoopEffect {
        fn process(&mut self, _buffer: &mut [f32], _channels: usize, _sample_rate: u32) {}
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }

    /// Automation targeting a hosted plugin's parameter (an effect-chain
    /// slot here) must write into its control.
    #[test]
    fn plugin_param_automation_writes_into_the_targeted_effect_control() {
        let track = TrackHandle::new(1);
        let control = crate::effects::EffectControl::new(
            "Amount".to_string(),
            Arc::new(AtomicF32::new(0.0)),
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
        track.effects.edit(|slots| slots.push(slot));

        let harness = MixHarness::new(vec![track]);
        harness.playing.store(true, Ordering::Relaxed);
        // A flat 50% clip covering beat 0 (the harness never advances the
        // playhead).
        harness
            .automation_tracks
            .publish(vec![crate::automation::PlacedAutomationTrack {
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
            }]);

        harness.render_block();
        // 50% of 0..200 is 100: scaled into the control's native range.
        assert_eq!(control.value.get(), 100.0, "automation should have scaled its 50% value into the control's own 0..200 native range and written it");

        // A drag in progress wins over automation.
        control.set_user_controlled(true);
        control.value.set(7.0);
        harness.render_block();
        assert_eq!(control.value.get(), 7.0, "a manual edit in progress should win over automation, not get immediately overwritten on the next block");

        // Released: still the user's for the rest of the pass.
        control.set_user_controlled(false);
        harness.render_block();
        assert_eq!(control.value.get(), 7.0);

        // Stop, then Play: automation drives it again.
        harness.playing.store(false, Ordering::Relaxed);
        harness.reset_generation.fetch_add(1, Ordering::Release);
        harness.render_block();
        harness.playing.store(true, Ordering::Relaxed);
        harness.render_block();
        assert_eq!(
            control.value.get(),
            100.0,
            "automation should drive the control again in a new pass"
        );
    }

    #[test]
    fn metronome_click_decays_to_near_silence_by_its_own_end() {
        let mut click = Metronome::new();
        click.trigger(false, 48_000);
        assert_eq!(click.remaining, click.total);
        let mut peak = 0.0f32;
        let mut last = 0.0f32;
        for _ in 0..click.total {
            last = click.next_sample(48_000);
            peak = peak.max(last.abs());
        }
        // A sine starting at phase 0 begins at a zero-crossing, not a
        // peak (no discontinuous jump at onset) -- the real amplitude
        // check is that it reaches close to full scale early on (a touch
        // under, since the decay is already acting during the ramp-up to
        // the sine's own first peak), then decays from there.
        assert!(
            peak > 0.8 * METRONOME_GAIN,
            "expected the click to reach close to its full gain, got peak {peak}"
        );
        assert!(
            last.abs() < 0.05,
            "expected the click to have decayed to near-silence by its own end, got {last}"
        );
        assert_eq!(click.remaining, 0, "the click must report itself finished");
        assert_eq!(click.next_sample(48_000), 0.0, "silent once finished");
    }

    #[test]
    fn metronome_accent_and_regular_beats_use_different_frequencies() {
        let mut click = Metronome::new();
        click.trigger(true, 48_000);
        assert_eq!(click.freq_hz, METRONOME_ACCENT_HZ);
        click.trigger(false, 48_000);
        assert_eq!(click.freq_hz, METRONOME_REGULAR_HZ);
        assert_ne!(METRONOME_ACCENT_HZ, METRONOME_REGULAR_HZ);
    }

    #[test]
    fn metronome_stays_silent_while_playing_if_not_enabled() {
        let harness = MixHarness::new(Vec::new());
        harness.playing.store(true, Ordering::Relaxed);
        harness.metronome_enabled.store(false, Ordering::Relaxed);
        let output = harness.render_block();
        assert!(
            output.iter().all(|&s| s == 0.0),
            "no click should sound with the metronome toggle off"
        );
    }

    #[test]
    fn metronome_clicks_on_the_downbeat_when_enabled_and_playing() {
        let harness = MixHarness::new(Vec::new());
        harness.playing.store(true, Ordering::Relaxed);
        harness.metronome_enabled.store(true, Ordering::Relaxed);
        // The playhead starts at sample 0, exactly the downbeat: the very
        // first block must contain an audible click.
        let output = harness.render_block();
        assert!(
            output.iter().any(|&s| s.abs() > 0.05),
            "expected an audible click right at the downbeat"
        );
    }

    #[test]
    fn count_in_clicks_without_advancing_the_playhead_or_flipping_playing() {
        let harness = MixHarness::new(Vec::new());
        // `AudioEngine::start_count_in`'s own arithmetic, inlined: one
        // 4/4 bar at 120 BPM, 48kHz.
        harness.time_sig_num.store(4, Ordering::Relaxed);
        harness
            .tempo_bpm_bits
            .store(120f32.to_bits(), Ordering::Relaxed);
        let bar_samples = beats_to_sample(4.0, 120.0, 48_000.0) as u32;
        harness
            .count_in_target_samples
            .store(bar_samples, Ordering::Relaxed);

        let mut heard_a_click = false;
        let mut blocks_rendered = 0;
        while harness.count_in_target_samples.load(Ordering::Relaxed) > 0 {
            let output = harness.render_block();
            if output.iter().any(|&s| s.abs() > 0.05) {
                heard_a_click = true;
            }
            assert!(
                !harness.playing.load(Ordering::Relaxed),
                "a count-in must never flip `playing` itself -- only the GUI does, once it sees `take_count_in_finished`"
            );
            assert_eq!(
                harness.playhead_samples.load(Ordering::Relaxed),
                0,
                "the playhead must not advance during a count-in"
            );
            blocks_rendered += 1;
            assert!(blocks_rendered < 1000, "count-in never finished");
        }
        assert!(
            heard_a_click,
            "expected at least one audible click during the count-in"
        );
        assert!(
            harness.count_in_finished.load(Ordering::Relaxed),
            "the finished flag must be set once the bar completes"
        );
    }

    /// Step 5.3: live events reach the instrument at the offsets their
    /// arrival times give, notes and controllers alike.
    #[test]
    fn live_events_reach_the_instrument_at_their_arrival_offsets() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let track = TrackHandle::new(1);
        track.set_instrument(Some(Box::new(OffsetTrackingInstrument {
            events: events.clone(),
        })));
        let prev = 5_000_000_000;
        let ms = 1_000_000;
        track.live_events.push_at(
            crate::live_events::LiveEvent::NoteOn {
                note: 60,
                velocity: 100,
            },
            prev + 2 * ms,
        );
        track.live_events.push_at(
            crate::live_events::LiveEvent::NoteOff { note: 60 },
            prev + 7 * ms,
        );
        let timing = crate::live_events::LiveTiming {
            prev_block_start_ns: prev,
            sample_rate: 48_000,
            frames: 512,
        };
        let mut slot = track.instrument.lock_for_test();
        track.drain_live_events(slot.as_mut().unwrap().as_mut(), &timing);
        drop(slot);
        assert_eq!(
            *events.lock_ignore_poison(),
            vec![(60, true, 96), (60, false, 336)]
        );
    }

    /// Step 5.1: after `reactivate_instrument(44_100)` a plugin activated
    /// at 48 kHz really runs at 44.1 kHz. The Sampler's default tone is a
    /// 440 Hz sine recorded at 48 kHz; rendered at the session rate it
    /// stays 440 Hz, so the same number of output frames holds 48/44.1
    /// times as many cycles once the plugin knows the new rate.
    #[test]
    fn a_reactivated_plugin_runs_at_the_new_sample_rate() {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("plugins/slimphonic_sampler/sampler.clap");
        let info = crate::clap_host::plugins_in_file(&path)
            .into_iter()
            .next()
            .expect("the bundled Sampler");
        let crossings = |track: &TrackHandle, rate: u32| {
            track.note_on(72, 127);
            let mut out = vec![0.0f32; 9_600 * 2];
            for block in out.chunks_mut(512 * 2) {
                track.render_for_test(block, 2, rate, 1.0, 1.0);
            }
            track.note_off(72);
            let mut silence = vec![0.0f32; 48_000 * 2];
            track.render_for_test(&mut silence, 2, rate, 1.0, 1.0);
            out.chunks(2)
                .skip(100)
                .collect::<Vec<_>>()
                .windows(2)
                .filter(|w| (w[0][0] < 0.0) != (w[1][0] < 0.0))
                .count() as f64
        };
        let track = TrackHandle::new(1);
        let (sampler, _) =
            crate::clap_host::instantiate_instrument(&info, 48_000, 512).expect("loads");
        track.set_instrument(Some(sampler));
        let at_48k = crossings(&track, 48_000);
        assert!(track.reactivate_instrument(44_100));
        let at_44k = crossings(&track, 44_100);
        let ratio = at_44k / at_48k;
        assert!(
            (ratio - 48_000.0 / 44_100.0).abs() < 0.02,
            "{at_48k} crossings at 48 kHz, {at_44k} after switching to 44.1 kHz"
        );
    }

    /// Step 4.2: with every buffer pre-sized, not even the *first* block
    /// (a full `MAX_BLOCK_FRAMES` one, with notes, a route into a bus,
    /// track automation and a live input) allocates or frees, and neither
    /// does the block after a track is removed.
    #[test]
    fn mix_callback_does_not_allocate_or_free_on_first_block() {
        let source = TrackHandle::new(1);
        source.set_instrument(Some(Box::new(ConstantInstrument)));
        source.set_input_gain(100.0);
        source.set_routes_to_master(true);
        source.set_input(Some(Arc::new(ToneCapture { level: 0.1 })));
        source.set_midi_notes(
            (0..8)
                .map(|k| PlacedMidiNote {
                    note: 60 + k,
                    start_beat: k as f32 * 0.02,
                    length_beats: 0.05,
                    velocity: 100,
                })
                .collect(),
        );
        let bus = TrackHandle::new(2);
        bus.set_routes_to_master(true);
        source.set_route_targets(vec![(bus.clone(), 80.0)]);
        let spare = TrackHandle::new(3);
        spare.set_instrument(Some(Box::new(ConstantInstrument)));
        spare.set_routes_to_master(true);
        let harness = MixHarness::new(vec![source.clone(), bus.clone(), spare.clone()]);
        harness.playing.store(true, Ordering::Relaxed);
        harness
            .automation_tracks
            .publish(vec![crate::automation::PlacedAutomationTrack {
                target: Some(crate::parameters::ParameterId::PluginParam(
                    crate::parameters::ParameterOwner::TrackStrip(2),
                    0,
                )),
                clips: vec![crate::automation::PlacedAutomationClip {
                    start_beats: 0.0,
                    length_beats: 16.0,
                    points: vec![
                        crate::automation::AutomationPoint {
                            id: 1,
                            time_beats: 0.0,
                            value: 20.0,
                            tension: 0.0,
                        },
                        crate::automation::AutomationPoint {
                            id: 2,
                            time_beats: 16.0,
                            value: 90.0,
                            tension: 0.3,
                        },
                    ],
                }],
            }]);
        let mut scratch = BlockScratch::new(crate::effects::MAX_BLOCK_FRAMES);
        let counts = || {
            (
                crate::alloc_tracking::thread_alloc_count(),
                crate::alloc_tracking::thread_dealloc_count(),
            )
        };

        let before = counts();
        harness.render_into(&mut scratch);
        assert_eq!(counts(), before, "(allocations, frees) in the first block");
        assert!(
            scratch.output.iter().any(|&s| s != 0.0),
            "the block had audio"
        );

        harness
            .tracks
            .edit(|tracks| tracks.retain(|t| !Arc::ptr_eq(t, &spare)));
        let before = counts();
        harness.render_into(&mut scratch);
        assert_eq!(
            counts(),
            before,
            "(allocations, frees) after removing a track"
        );
        harness.collect_retired();
    }

    /// Step 4.1: a callback longer than `MAX_BLOCK_FRAMES` is rendered
    /// in blocks that each fit, every frame gets signal, and the playhead
    /// advances by the whole callback.
    #[test]
    fn a_callback_longer_than_max_block_frames_renders_in_blocks() {
        let track = TrackHandle::new(1);
        track.set_instrument(Some(Box::new(ConstantInstrument)));
        track.set_input_gain(100.0);
        track.set_routes_to_master(true);
        let harness = MixHarness::new(vec![track]);
        harness.playing.store(true, Ordering::Relaxed);
        harness
            .loop_length_beats_bits
            .store(1000.0f32.to_bits(), Ordering::Relaxed);
        let max = crate::effects::MAX_BLOCK_FRAMES;
        let frames = max * 2 + 1000;
        let mut output = vec![0.0f32; frames * 2];
        // Sized like the real callback's state, for at most one block.
        let mut scratch = BlockScratch::new(max);
        let mut block_frames = Vec::new();
        let panicked = render_in_blocks(&mut output, 2, &mut 0, |block| {
            block_frames.push(block.len() / 2);
            harness.mix_block(block, &mut scratch);
        });
        assert_eq!(panicked, 0);
        assert_eq!(block_frames, vec![max, max, 1000]);
        assert!(
            output.chunks(2).all(|f| f[0] != 0.0 && f[1] != 0.0),
            "every frame carries the instrument"
        );
        assert_eq!(
            harness.playhead_samples.load(Ordering::Relaxed),
            frames as u64
        );
    }

    /// A panicking block is silenced on its own; the blocks around it
    /// still render.
    #[test]
    fn a_panicking_block_is_silenced_without_the_rest_of_the_callback() {
        let max = crate::effects::MAX_BLOCK_FRAMES;
        let mut output = vec![0.0f32; (max * 2 + 10) * 2];
        let mut calls = 0;
        let mut consecutive = 0;
        let panicked = render_in_blocks(&mut output, 2, &mut consecutive, |block| {
            calls += 1;
            block.fill(1.0);
            if calls == 2 {
                panic!("a block panics");
            }
        });
        assert_eq!(panicked, 1);
        assert!(output[..max * 2].iter().all(|&s| s == 1.0));
        assert!(output[max * 2..max * 4].iter().all(|&s| s == 0.0));
        assert!(output[max * 4..].iter().all(|&s| s == 1.0));
        assert_eq!(consecutive, 0, "the chunk after the panic rendered");
    }

    /// Step 4.3: panicking chunks are counted in a row across callbacks,
    /// so a callback of several chunks that all panic still reaches the
    /// rebuild threshold, and any chunk that renders resets the count.
    #[test]
    fn consecutive_panics_count_chunks_across_callbacks() {
        let max = crate::effects::MAX_BLOCK_FRAMES;
        let mut consecutive = 0;
        // Three callbacks of three chunks each, all panicking.
        for _ in 0..3 {
            let mut output = vec![0.0f32; max * 3 * 2];
            let panicked = render_in_blocks(&mut output, 2, &mut consecutive, |_| panic!("always"));
            assert_eq!(panicked, 3);
        }
        assert_eq!(consecutive, 9);
        assert!(consecutive >= REBUILD_AFTER_CONSECUTIVE_PANICS);
        // One good chunk resets it.
        let mut output = vec![0.0f32; 16];
        render_in_blocks(&mut output, 2, &mut consecutive, |_| {});
        assert_eq!(consecutive, 0);
    }

    /// Step 2.19's proof. For 2 s another thread publishes notes, routes,
    /// automation and an input binding and collects retirees as fast as it
    /// can, while this thread renders: rendering neither allocates nor
    /// frees, and once the publisher stops, its last values are the ones
    /// the audio side uses.
    #[test]
    fn publishing_while_rendering_never_allocates_on_the_audio_thread_and_every_change_lands() {
        let source = TrackHandle::new(1);
        source.set_instrument(Some(Box::new(ConstantInstrument)));
        source.set_input_gain(100.0);
        source.set_routes_to_master(true);
        let bus = TrackHandle::new(2);
        bus.set_routes_to_master(true);
        let notes_for = |i: u64| -> Vec<PlacedMidiNote> {
            (0..4)
                .map(|k| PlacedMidiNote {
                    note: 48 + ((i + k) % 24) as u8,
                    start_beat: k as f32 * 0.5,
                    length_beats: 0.25,
                    velocity: 100,
                })
                .collect()
        };
        let automation_for = |i: u64| {
            let value = (i % 100) as f32;
            vec![crate::automation::PlacedAutomationTrack {
                target: Some(crate::parameters::ParameterId::PluginParam(
                    crate::parameters::ParameterOwner::TrackStrip(2),
                    0,
                )),
                clips: vec![crate::automation::PlacedAutomationClip {
                    start_beats: 0.0,
                    length_beats: 8.0,
                    points: vec![
                        crate::automation::AutomationPoint {
                            id: 1,
                            time_beats: 0.0,
                            value,
                            tension: 0.0,
                        },
                        crate::automation::AutomationPoint {
                            id: 2,
                            time_beats: 8.0,
                            value,
                            tension: 0.0,
                        },
                    ],
                }],
            }]
        };
        let capture: Arc<dyn crate::audio_input::InputCapture> =
            Arc::new(ToneCapture { level: 0.1 });
        let harness = MixHarness::new(vec![source.clone(), bus.clone()]);
        harness.playing.store(true, Ordering::Relaxed);
        harness
            .loop_length_beats_bits
            .store(8.0f32.to_bits(), Ordering::Relaxed);

        // Warm-up, with every published shape present, so every scratch
        // buffer the real callback keeps has grown.
        let mut scratch = BlockScratch::new(256);
        for i in 0..200 {
            source.set_midi_notes(notes_for(i));
            source.set_route_targets(vec![(bus.clone(), 50.0)]);
            harness.automation_tracks.publish(automation_for(i));
            source.set_input(i.is_multiple_of(2).then(|| capture.clone()));
            harness.render_into(&mut scratch);
            harness.collect_retired();
        }

        let stop = AtomicBool::new(false);
        let (last, allocs, deallocs, blocks) = std::thread::scope(|scope| {
            let publisher = scope.spawn(|| {
                let mut i = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    i += 1;
                    source.set_midi_notes(notes_for(i));
                    source.set_route_targets(vec![(bus.clone(), (i % 100) as f32)]);
                    harness.automation_tracks.publish(automation_for(i));
                    source.set_input(i.is_multiple_of(2).then(|| capture.clone()));
                    harness.collect_retired();
                }
                i
            });
            let allocs_before = crate::alloc_tracking::thread_alloc_count();
            let deallocs_before = crate::alloc_tracking::thread_dealloc_count();
            let start = std::time::Instant::now();
            let mut blocks = 0u32;
            while start.elapsed() < std::time::Duration::from_secs(2) {
                harness.render_into(&mut scratch);
                blocks += 1;
            }
            let allocs = crate::alloc_tracking::thread_alloc_count() - allocs_before;
            let deallocs = crate::alloc_tracking::thread_dealloc_count() - deallocs_before;
            stop.store(true, Ordering::Relaxed);
            (
                publisher.join().expect("publisher"),
                allocs,
                deallocs,
                blocks,
            )
        });
        assert_eq!(allocs, 0, "rendering allocated while values were published");
        assert_eq!(deallocs, 0, "rendering freed while values were published");
        assert!(blocks > 100 && last > 100, "both sides really ran");

        // The publisher's last frame, then a block to install it.
        harness.collect_retired();
        harness.render_into(&mut scratch);
        assert_eq!(
            source.midi_notes.current().unwrap().notes(),
            notes_for(last)
        );
        let routes = source.route_targets.current().unwrap();
        assert_eq!(routes.len(), 1);
        assert!(Arc::ptr_eq(&routes[0].0, &bus));
        assert_eq!(routes[0].1, (last % 100) as f32);
        drop(routes);
        assert_eq!(
            **harness.automation_tracks.current().unwrap(),
            automation_for(last)
        );
        assert_eq!(
            source.input.current().unwrap().is_some(),
            last.is_multiple_of(2)
        );
        // No lost blocks. (`overrun_blocks` is wall-clock timing, which a
        // loaded test machine can trip; it isn't what this proves.)
        assert_eq!(counter(&harness, "lost_instrument_lock"), 0);
        assert_eq!(counter(&harness, "lost_effect_lock"), 0);
    }

    /// Offline CPU benchmark of `mix_callback`, run by hand:
    /// `cargo test --release bench_mix_callback -- --ignored --nocapture --test-threads=1`.
    /// Eight tracks, each a real TriadicSynth playing the smoke song's
    /// two-bar clip (`app_smoke::smoke_clip`) on a loop, one of them into
    /// a Reverb. Prints µs per 256-frame block, the median of several
    /// batches, for comparing builds. It reuses one `BlockScratch` across
    /// blocks, as the real callback does, so no per-block setup is timed.
    #[test]
    #[ignore = "benchmark: run by hand with --release -- --ignored --nocapture --test-threads=1"]
    fn bench_mix_callback() {
        use crate::clap_host;
        use crate::effects::{EffectSlot, EffectSource};
        let bundled = |dir: &str, file: &str| {
            let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("plugins")
                .join(dir)
                .join(file);
            clap_host::plugins_in_file(&path)
                .into_iter()
                .next()
                .unwrap_or_else(|| panic!("{file} loads"))
        };
        let synth = bundled("slimphonic_triadic_synth", "triadic_synth.clap");
        let notes: Vec<PlacedMidiNote> = crate::app_smoke::smoke_clip(1)
            .notes
            .iter()
            .map(|n| PlacedMidiNote {
                note: n.note,
                start_beat: n.start_beat,
                length_beats: n.length_beats,
                velocity: n.velocity,
            })
            .collect();
        let tracks: Vec<Arc<TrackHandle>> = (1..=8)
            .map(|id| {
                let track = TrackHandle::new(id);
                let (instrument, _) =
                    clap_host::instantiate_instrument(&synth, 48_000, 256).expect("synth loads");
                track.set_instrument(Some(instrument));
                track.set_midi_notes(notes.clone());
                track
            })
            .collect();
        let reverb = bundled("slimphonic_reverb", "reverb.clap");
        let (effect, controls) =
            clap_host::instantiate(&reverb, 48_000, 256).expect("reverb loads");
        let source = EffectSource::Clap {
            path: reverb.path.clone(),
            plugin_id: reverb.plugin_id.clone(),
        };
        let slot = EffectSlot::new("Reverb".into(), source, controls, effect, None);
        tracks[0].effects.edit(|slots| slots.push(slot));
        let harness = MixHarness::new(tracks);
        harness
            .loop_length_beats_bits
            .store(8.0f32.to_bits(), Ordering::Relaxed);
        harness.playing.store(true, Ordering::Relaxed);
        let mut scratch = BlockScratch::new(256);
        for _ in 0..200 {
            harness.render_into(&mut scratch);
        }
        const BATCH: usize = 1000;
        let mut per_block: Vec<f64> = (0..7)
            .map(|_| {
                let start = std::time::Instant::now();
                for _ in 0..BATCH {
                    harness.render_into(&mut scratch);
                }
                start.elapsed().as_secs_f64() * 1e6 / BATCH as f64
            })
            .collect();
        per_block.sort_by(|a, b| a.total_cmp(b));
        println!(
            "[bench] mix_callback, 8 TriadicSynth tracks + 1 Reverb: {:.2} µs per 256-frame block \
             (median of 7 x {BATCH}); lost blocks: {:?}",
            per_block[3],
            harness.dropouts.snapshot()
        );
    }

    /// `SortedNotes::in_segment` never drops a note the full scan would
    /// act on: over random, unsorted, overlapping notes (long, zero-length,
    /// negative-start) and random segments and tempos, every note that
    /// starts in the segment or spans its start is in the slice.
    #[test]
    fn in_segment_keeps_every_note_the_full_scan_would_consider() {
        let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut rand = move || {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 33) as f32 / (1u64 << 31) as f32
        };
        for round in 0..200 {
            let notes: Vec<PlacedMidiNote> = (0..(1 + round % 60))
                .map(|_| PlacedMidiNote {
                    note: 60,
                    start_beat: rand() * 64.0 - 2.0,
                    length_beats: match (rand() * 4.0) as u32 {
                        0 => 0.0,
                        1 => rand() * 40.0,
                        _ => rand() * 0.5,
                    },
                    velocity: 100,
                })
                .collect();
            let sorted = SortedNotes::new(notes.clone());
            for _ in 0..50 {
                let tempo = 40.0 + rand() as f64 * 200.0;
                let sr = 48_000.0;
                let seg_start = (rand() as f64 * 70.0 * 60.0 / tempo * sr) as i64 - 4_000;
                let seg_end = seg_start + 1 + (rand() * 1024.0) as i64;
                let slice = sorted.in_segment(seg_start, seg_end, tempo, sr);
                for n in &notes {
                    let start = beats_to_sample(n.start_beat as f64, tempo, sr);
                    let end = beats_to_sample(n.end_beat(), tempo, sr);
                    let onset = start >= seg_start && start < seg_end;
                    let spans = start < seg_start && end > seg_start;
                    if onset || spans {
                        assert!(
                            slice.contains(n),
                            "{n:?} missing for [{seg_start}, {seg_end}) at {tempo} bpm"
                        );
                    }
                }
            }
        }
    }

    /// Notes published out of order still play in time order.
    #[test]
    fn unsorted_notes_play_in_order() {
        let (track, calls) = spy_track(1);
        track.set_midi_notes(vec![
            PlacedMidiNote {
                note: 67,
                start_beat: 1.0,
                length_beats: 0.1,
                velocity: 100,
            },
            PlacedMidiNote {
                note: 60,
                start_beat: 0.0,
                length_beats: 0.1,
                velocity: 100,
            },
            PlacedMidiNote {
                note: 64,
                start_beat: 0.5,
                length_beats: 0.1,
                velocity: 100,
            },
        ]);
        let harness = MixHarness::new(vec![track]);
        harness.playing.store(true, Ordering::Relaxed);
        for _ in 0..200 {
            harness.render_block();
        }
        let ons: Vec<Spied> = notes_and_resets(&calls)
            .into_iter()
            .filter(|c| matches!(c, Spied::On(_)))
            .collect();
        assert_eq!(ons, vec![Spied::On(60), Spied::On(64), Spied::On(67)]);
    }

    /// Offline benchmark of the per-block note scan (`schedule_block`),
    /// run by hand: `cargo test --release bench_note_scan -- --ignored
    /// --nocapture --test-threads=1`. 20 tracks x 5 000 placed notes (four
    /// per beat, so the song is 1 250 beats), a 128-frame block walking
    /// forward through the song, and a do-nothing instrument, so only the
    /// scan itself is timed. Prints µs per block for all 20 tracks.
    #[test]
    #[ignore = "benchmark: run by hand with --release -- --ignored --nocapture --test-threads=1"]
    fn bench_note_scan() {
        const TRACKS: u64 = 20;
        const NOTES: usize = 5_000;
        const FRAMES: usize = 128;
        let notes: Vec<PlacedMidiNote> = (0..NOTES)
            .map(|i| PlacedMidiNote {
                note: 36 + (i % 48) as u8,
                start_beat: i as f32 * 0.25,
                length_beats: 0.2,
                velocity: 100,
            })
            .collect();
        let tracks: Vec<Arc<TrackHandle>> = (1..=TRACKS)
            .map(|id| {
                let track = TrackHandle::new(id);
                track.set_midi_notes(notes.clone());
                track
            })
            .collect();
        crate::lock::as_audio_thread(|| {
            for track in &tracks {
                track.refresh_published();
            }
            let mut instrument = ConstantInstrument;
            let mut note_offs = Vec::with_capacity(NOTES_RESERVED);
            let mut note_ons = Vec::with_capacity(NOTES_RESERVED);
            let mut base: i64 = 0;
            let mut block = |base: &mut i64| {
                for track in &tracks {
                    schedule_block(
                        track,
                        &mut instrument,
                        &mut note_offs,
                        &mut note_ons,
                        *base,
                        FRAMES,
                        None,
                        120.0,
                        48_000.0,
                    );
                }
                *base += FRAMES as i64;
            };
            // The previous full scan's per-note work (both conversions, the
            // onset/span tests, `is_note_active`), over every note, as the
            // interleaved reference: the old code can't be built into the
            // same process otherwise.
            let mut full_base: i64 = 0;
            let full_scan = |base: &mut i64| {
                let mut hits = 0usize;
                let seg_end = *base + FRAMES as i64;
                for track in &tracks {
                    let notes = track.midi_notes.current().expect("published");
                    for n in notes.notes() {
                        let start = beats_to_sample(n.start_beat as f64, 120.0, 48_000.0);
                        let end = beats_to_sample(n.end_beat(), 120.0, 48_000.0);
                        let onset = start >= *base && start < seg_end;
                        let spans = start < *base && end > *base && !track.is_note_active(n.note);
                        hits += (onset || spans) as usize;
                    }
                }
                *base += FRAMES as i64;
                std::hint::black_box(hits);
            };
            for _ in 0..200 {
                block(&mut base);
                full_scan(&mut full_base);
            }
            const BATCH: usize = 2_000;
            let mut new_us = Vec::new();
            let mut full_us = Vec::new();
            for _ in 0..7 {
                let start = std::time::Instant::now();
                for _ in 0..BATCH {
                    block(&mut base);
                }
                new_us.push(start.elapsed().as_secs_f64() * 1e6 / BATCH as f64);
                let start = std::time::Instant::now();
                for _ in 0..BATCH {
                    full_scan(&mut full_base);
                }
                full_us.push(start.elapsed().as_secs_f64() * 1e6 / BATCH as f64);
            }
            new_us.sort_by(|a, b| a.total_cmp(b));
            full_us.sort_by(|a, b| a.total_cmp(b));
            let budget_us = FRAMES as f64 / 48_000.0 * 1e6;
            println!(
                "[bench] note scan, {TRACKS} tracks x {NOTES} notes, µs per {FRAMES}-frame block \
                 (median of 7 x {BATCH}; {budget_us:.0} µs budget): schedule_block {:.2} \
                 ({:.2} %) | full-scan reference {:.2} ({:.2} %)",
                new_us[3],
                new_us[3] / budget_us * 100.0,
                full_us[3],
                full_us[3] / budget_us * 100.0,
            );
        });
    }
}

#[cfg(test)]
mod sample_rate_selection_tests {
    use super::*;

    #[test]
    fn prefers_48khz_in_a_wide_open_range() {
        // A PipeWire-style 1..384000 range: 48kHz must win over the top.
        assert_eq!(pick_target_sample_rate(8_000, 192_000), 48_000);
    }

    #[test]
    fn prefers_48khz_even_when_a_lower_top_is_available() {
        assert_eq!(pick_target_sample_rate(8_000, 96_000), 48_000);
    }

    #[test]
    fn does_not_blindly_chase_an_absurd_reported_maximum() {
        // 200kHz isn't a real rate; 48kHz inside the range wins.
        assert_eq!(pick_target_sample_rate(44_100, 200_000), 48_000);
    }

    #[test]
    fn falls_back_to_max_rate_when_no_standard_rate_is_in_range() {
        assert_eq!(pick_target_sample_rate(50_000, 60_000), 60_000);
    }

    #[test]
    fn common_44_1k_only_interface_still_gets_44_1k() {
        assert_eq!(pick_target_sample_rate(44_100, 44_100), 44_100);
    }

    #[test]
    fn an_interface_without_48k_or_44_1k_still_gets_its_own_highest_rate() {
        // No 48k/44.1k available: climb to the highest known rate in range.
        assert_eq!(pick_target_sample_rate(88_200, 96_000), 96_000);
    }
}
