//! The app's side of a sandboxed plugin: `SandboxedEffect` stands in the effect chain and
//! `SandboxedInstrument` in the instrument slot where the plugin would. Both run one
//! `Pipeline`, which posts each call's input (an instrument's is silence), sidechain, transport,
//! notes and parameter values to the host child and plays what came back one pipeline delay `D`
//! earlier, with the notes the plugin sent and its readouts (`docs/plugin-hosting.md`,
//! sandbox). Its audio half touches only the shared block's atomics, the rings and the
//! doorbell: no allocation, no lock, and no wait but in a block with no deadline
//! (`TransportInfo::offline`). Once the block is marked dead an effect plays its input and an
//! instrument is silent.

use super::gui::SandboxedGui;
use super::link::{ControlSpec, Load, PluginKind, Reply, Request};
use super::wire::{
    Replay, Wire, WireEvent, WireParam, CHANNELS, JOB_DISCONTINUITY, JOB_FLUSH_ONLY, JOB_NOTES,
    JOB_RESET, JOB_TRANSPORT, PARAM_GESTURE_BEGIN, PARAM_GESTURE_END, PARAM_HEARD, PARAM_VALUE,
};
use super::{Host, SYNC_TIMEOUT};
use crate::atomic_value::{AtomicF32, HeardSlot};
use crate::effects::{Effect, EffectControl, EffectRole, ParamCell, MAX_BLOCK_FRAMES};
use crate::instrument::{Instrument, TransportInfo};
use crate::midi_clip::NoteExpressionKind;
use crate::note_input::{NOTE_BLOCK_CAPACITY, NOTE_EVENT_ROOM};
use crate::note_log::{NoteList, TapEvent, TapKind};
use crate::param_mirror::{InFlight, ParamEvent, ParamMirror};
use crate::plugin_readouts::PluginReadouts;
use crate::plugin_sleep::HeldNotes;
use crate::plugin_source::{Instantiated, PluginFacts, PluginSource, SavedPluginState};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// `D` when the stream's block size is not known yet.
pub(crate) const DEFAULT_DELAY_FRAMES: u32 = 1024;

/// How long a child gets to load its plugin; a big library takes seconds.
const LOAD_TIMEOUT: Duration = Duration::from_secs(30);

/// Loads `source` as an effect in a host child of its own (`instantiate`).
pub(super) fn instantiate_effect(
    source: &PluginSource,
    display_name: &str,
    sample_rate: u32,
    state: Option<&SavedPluginState>,
    role: EffectRole,
    stream_block: Option<u32>,
) -> Result<Instantiated<Box<dyn Effect>>, String> {
    let kind = (PluginKind::Effect, role);
    instantiate(kind, source, display_name, sample_rate, state, stream_block).map(|loaded| {
        loaded.map(|pipeline| Box::new(SandboxedEffect::new(pipeline)) as Box<dyn Effect>)
    })
}

/// Loads `source` as an instrument in a host child of its own (`instantiate`).
pub(super) fn instantiate_instrument(
    source: &PluginSource,
    display_name: &str,
    sample_rate: u32,
    state: Option<&SavedPluginState>,
    stream_block: Option<u32>,
) -> Result<Instantiated<Box<dyn Instrument>>, String> {
    let kind = (PluginKind::Instrument, EffectRole::Audio);
    let loaded = instantiate(kind, source, display_name, sample_rate, state, stream_block)?;
    let cells = loaded.controls.iter().map(EffectControl::cell).collect();
    Ok(loaded
        .map(|pipeline| Box::new(SandboxedInstrument::new(pipeline, cells)) as Box<dyn Instrument>))
}

/// Loads `source` as `kind` (in `role`, an effect's) in a host child of its own, with the output
/// `stream_block` frames (the stream's block size, else `DEFAULT_DELAY_FRAMES`) behind the
/// input. The controls are
/// the plugin's own, as declared, and its main-thread half is a `SandboxedGui`; its latency is
/// the plugin's plus that delay, so delay compensation lines it up as any latent plugin. The
/// pipeline is what the proxy of that kind runs.
fn instantiate(
    (kind, role): (PluginKind, EffectRole),
    source: &PluginSource,
    display_name: &str,
    sample_rate: u32,
    state: Option<&SavedPluginState>,
    stream_block: Option<u32>,
) -> Result<Instantiated<Pipeline>, String> {
    let mut host = Host::start().map_err(|e| format!("the plugin host did not start: {e}"))?;
    let request = Request::Instantiate(Load {
        kind,
        role,
        source: source.clone(),
        display_name: display_name.to_string(),
        sample_rate,
        max_frames: MAX_BLOCK_FRAMES as u32,
        channels: CHANNELS as u32,
        state: state.map(SavedPluginState::encode),
    });
    let reply = host
        .request(&request, LOAD_TIMEOUT)
        .map_err(|e| format!("the plugin host did not answer: {e}"))?;
    let Reply::Instantiated(loaded) = reply else {
        return Err("the plugin host answered out of turn".to_string());
    };
    let loaded = loaded?;
    // Published by the child before it answered.
    let facts = host.wire.facts();
    let delay = stream_block
        .unwrap_or(DEFAULT_DELAY_FRAMES)
        .clamp(1, MAX_BLOCK_FRAMES as u32);
    let controls: Vec<EffectControl> = loaded.controls.iter().map(ControlSpec::control).collect();
    let params = ParamLink::new(&controls);
    let last_state = match state {
        Some(state) => Some(state.clone()),
        None => loaded.state.and_then(|bytes| source.decode_state(bytes)),
    };
    let shared = Arc::new(Shared {
        delay: AtomicU32::new(delay),
        ..Default::default()
    });
    let pipeline = Pipeline::new(
        host.wire.clone(),
        shared.clone(),
        display_name,
        params.clone(),
        &controls,
    );
    let readouts = shared.readouts.clone();
    let mut gui = SandboxedGui::new(
        host,
        source.clone(),
        params,
        shared,
        last_state,
        loaded.init_state,
        loaded.note_names,
    );
    gui.loads_files = loaded.loads_files;
    Ok(Instantiated {
        plugin: pipeline,
        controls,
        state_refused: loaded.state_refused,
        native_gui: Some(Box::new(gui)),
        facts: PluginFacts {
            readouts,
            has_sidechain_port: facts.has_sidechain,
            has_note_port: facts.has_note_input,
            loads_files: loaded.loads_files,
            preset_file_types: loaded.preset_file_types,
            // The plugin's own context menu is not forwarded (Bram, 2026-11-12: dropped under
            // the sandbox), so the wrapper bar offers none.
            context_menu_supported: false,
            latency: facts.latency.saturating_add(delay),
        },
    })
}

/// What both halves of a sandboxed plugin know of its parameters.
#[derive(Clone)]
pub(super) struct ParamLink {
    /// The controls' values, and what was last posted for each as `delivered`: the walk sends
    /// a control whose value moved off it, and an adoption compares against it.
    pub mirror: ParamMirror,
    /// Per control, the seq of the newest job that carried its value: a plugin edit tagged
    /// with an older seq is one the app has overwritten since.
    pub sent_seq: Arc<[AtomicU64]>,
    /// Per control, the value the child's control holds as far as the app knows: the last
    /// one posted or adopted from the child. Under a stamp the walk sends the heard value, not
    /// the control's own; one that moved meanwhile goes out with the stamp.
    pub child_values: Arc<[AtomicF32]>,
}

impl ParamLink {
    pub(super) fn new(controls: &[EffectControl]) -> Self {
        let mirror = ParamMirror::with_gestures(
            controls.iter().map(|c| c.value.clone()).collect(),
            controls.iter().map(|c| c.gesture_seq.clone()).collect(),
        )
        .with_heard(controls.iter().map(|c| c.heard.clone()).collect());
        Self {
            mirror,
            sent_seq: controls.iter().map(|_| AtomicU64::new(0)).collect(),
            child_values: controls
                .iter()
                .map(|c| AtomicF32::new(c.value.get()))
                .collect(),
        }
    }
}

/// What the audio half publishes for the main-thread half: the pipeline delay, which the slot's
/// latency includes, what the child cost in audio, which the dropout counters add, and the
/// plugin's readouts.
#[derive(Default)]
pub(super) struct Shared {
    /// `D`. It only grows, to a call longer than it (`Pipeline::run`).
    pub delay: AtomicU32,
    /// Frames that played as input because the live child was late.
    pub late_frames: AtomicU64,
    /// Calls not posted because the child was a whole ring behind.
    pub skipped_calls: AtomicU64,
    /// The slot's (or track's) readouts: what the plugin showed after the frames played last,
    /// `D` late as its audio (`WireReadouts`), and the attention the main-thread half raises.
    pub readouts: Arc<PluginReadouts>,
}

/// What either proxy does with the child, call by call. Ring positions count frames from `D`: a
/// call's input goes to the ring at `w` and its output is read from `w - D`, so the plugin's
/// output (and the notes it sends) reach the app `D` frames late.
pub(crate) struct Pipeline {
    /// The block shared with the child, which the main-thread half (`SandboxedGui`) owns.
    wire: Arc<Wire>,
    /// The ring position of the next call's first frame.
    w: u64,
    /// The pipeline delay `D`. It only grows, to a call longer than it (`Pipeline::run`).
    delay: u64,
    /// `delay` and the losses, for the main-thread half.
    shared: Arc<Shared>,
    /// The plugin's name, for a render that fails waiting for it.
    name: Arc<str>,
    /// Frames before this position are void: an effect plays its input in place, an instrument
    /// silence (priming, and what was in flight at a reset or a skipped stretch).
    void_until: u64,
    /// Job flags waiting for the next post.
    pending_flags: u32,
    /// The latest `set_transport`, sent with the next post (`JOB_TRANSPORT`).
    transport: TransportInfo,
    playhead_samples: u64,
    /// The notes handed over since the last post (`JOB_NOTES`): an effect's `set_notes`, an
    /// instrument's event calls. Allocated once.
    notes: Vec<WireEvent>,
    /// The notes the plugin sent with the frames the last call played, offsets into that call
    /// (`take_output_events`). Allocated once.
    sent: Vec<TapEvent>,
    /// Events refused for want of room since `take_dropped_events` last looked, and the
    /// child's own count (`Wire::dropped_events`) as it last read it.
    dropped: u64,
    child_dropped: u64,
    /// The last call found the block dead and played its input: nothing it posted reached the
    /// plugin (`SandboxedEffect::take_notes` passes its notes through).
    dead_call: bool,
    /// `deliver_pending_params` ran: the slot was skipped, so what is in flight is stale.
    void_next_call: bool,
    params: ParamLink,
    /// What the walk queued and the gesture edges sent (`ParamMirror::queue_pending`).
    in_flight: InFlight,
    /// The controls' heard slots, to tell a heard value from a value: the walk's heard values
    /// go out with the stamps (`PARAM_HEARD`).
    heard: Vec<HeardSlot>,
    /// The walk's output for the next post. Allocated once, four a control at most: a
    /// gesture's edges, the value and a heard value.
    param_entries: Vec<WireParam>,
}

impl Pipeline {
    pub(super) fn new(
        wire: Arc<Wire>,
        shared: Arc<Shared>,
        name: &str,
        params: ParamLink,
        controls: &[EffectControl],
    ) -> Self {
        let delay = u64::from(shared.delay.load(Ordering::Relaxed));
        Self {
            wire,
            w: delay,
            delay,
            shared,
            name: Arc::from(name),
            void_until: delay,
            pending_flags: 0,
            transport: TransportInfo::default(),
            playhead_samples: 0,
            notes: Vec::with_capacity(NOTE_EVENT_ROOM),
            sent: Vec::with_capacity(NOTE_EVENT_ROOM),
            dropped: 0,
            child_dropped: 0,
            dead_call: false,
            void_next_call: false,
            in_flight: params.mirror.in_flight(),
            heard: controls.iter().map(|c| c.heard.clone()).collect(),
            param_entries: Vec::with_capacity(4 * controls.len()),
            params,
        }
    }

    /// Waits (test only) until the child has finished every posted job.
    #[cfg(test)]
    pub(crate) fn settle(&self) {
        let block = &self.wire;
        assert!(
            block.wait_done(block.posted(), Duration::from_secs(5)),
            "the child stopped"
        );
    }

    #[cfg(test)]
    pub(crate) fn late_frames(&self) -> u64 {
        self.shared.late_frames.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(crate) fn skipped_calls(&self) -> u64 {
        self.shared.skipped_calls.load(Ordering::Relaxed)
    }

    /// Audio thread: adds to a loss counter (`Shared`); most calls add nothing.
    fn count(counter: &AtomicU64, n: u64) {
        if n > 0 {
            counter.fetch_add(n, Ordering::Relaxed);
        }
    }

    /// Walks the controls as an in-process audio half does (`ParamMirror::queue_pending`, in
    /// this block's serial) into `param_entries`: what the next post carries. Whether anything
    /// is to be sent.
    fn walk_params(&mut self) -> bool {
        let serial = self.transport.block_serial;
        let Self {
            params,
            in_flight,
            heard,
            param_entries,
            ..
        } = self;
        param_entries.clear();
        let entry = |kind, index: usize, value| WireParam {
            kind,
            index: index as u32,
            value,
        };
        params.mirror.queue_pending(in_flight, serial, |event| {
            param_entries.push(match event {
                // Sent below, with every stamp.
                ParamEvent::Value(i, _) if heard[i].at(serial).is_some() => return,
                ParamEvent::Value(i, value) => entry(PARAM_VALUE, i, value),
                ParamEvent::GestureBegin(i) => entry(PARAM_GESTURE_BEGIN, i, 0.0),
                ParamEvent::GestureEnd(i) => entry(PARAM_GESTURE_END, i, 0.0),
            })
        });
        // The child's controls are stamped in exactly the blocks the app's are, over the
        // app's own value, so the end of a lane (deleted, a Stop, a missed lock) falls back to
        // the same value on the same block.
        params
            .mirror
            .for_each_heard(in_flight, serial, |i, heard, value| {
                if value.to_bits() != params.child_values[i].get().to_bits() {
                    param_entries.push(entry(PARAM_VALUE, i, value));
                }
                param_entries.push(entry(PARAM_HEARD, i, heard));
            });
        !param_entries.is_empty()
    }

    /// After a post of the walk's entries: posted (`Some(seq)`) they count as sent, the values
    /// with the job's seq; refused they stay pending for the next post.
    fn settle_walk(&mut self, posted: Option<u64>) {
        let Some(seq) = posted else {
            self.params.mirror.discard(&mut self.in_flight);
            return;
        };
        for entry in &self.param_entries {
            if entry.kind == PARAM_VALUE {
                let index = entry.index as usize;
                self.params.sent_seq[index].store(seq, Ordering::Release);
                self.params.child_values[index].set(entry.value);
            }
        }
        self.params.mirror.commit(&mut self.in_flight);
    }

    /// Posts the pending parameter values in a job of no frames, which the child delivers
    /// without processing (`deliver_pending_params`). The job's seq; `None` when nothing was
    /// pending or the rings had no room (no audio is lost: the values stay pending).
    fn post_params_only(&mut self) -> Option<u64> {
        if !self.walk_params() {
            self.params.mirror.commit(&mut self.in_flight);
            return None;
        }
        // The transport rides along for its block serial, which a heard value is stamped with.
        let replay = Replay {
            flags: JOB_FLUSH_ONLY,
            transport: self.transport,
            params: &self.param_entries,
            ..Default::default()
        };
        let posted = self.wire.post(self.w, &[], 0, &replay);
        self.settle_walk(posted);
        posted
    }

    /// One stereo call: posts `buffer` as its input and plays what is back of the frames `D`
    /// earlier, keeping the notes the plugin sent with them (`take_output_events`) and showing
    /// its readouts as of them. Returns the frames of `buffer` the plugin's output replaced; the
    /// rest keep the input (void or late).
    fn run(&mut self, buffer: &mut [f32], sidechain: Option<&[f32]>) -> (usize, usize) {
        let frames = (buffer.len() / CHANNELS) as u64;
        self.sent.clear();
        self.dead_call = self.wire.is_dead();
        if self.dead_call {
            // Nothing will come back: the input plays and a render cannot wait. Not counted:
            // the failure is reported once, and a slot left dead would bury real losses.
            if self.transport.offline {
                crate::audio::note_stalled_plugin(&self.name);
            }
            self.notes.clear();
            return (0, 0);
        }
        if frames > self.delay {
            // Read `D` late, a longer call would read frames it posts itself, which the child
            // cannot have finished: `D` grows to it for good (a quantum that changed live may
            // change again), this call plays its input (a gap, not a loss: the stream changed,
            // not the child), and the latency republishes as L + D.
            self.delay = frames;
            self.shared.delay.store(frames as u32, Ordering::Relaxed);
            self.w = self.w.max(frames);
            self.void_until = self.w;
        }
        if std::mem::take(&mut self.void_next_call) {
            self.void_until = self.w;
        }
        self.walk_params();
        let replay = Replay {
            flags: self.pending_flags,
            transport: self.transport,
            playhead_samples: self.playhead_samples,
            sidechain,
            notes: &self.notes,
            params: &self.param_entries,
        };
        let posted = self.wire.post(self.w, buffer, 0, &replay);
        self.settle_walk(posted);
        match posted {
            Some(_) => self.pending_flags = 0,
            None => {
                // These frames and their notes never reach the child; reading their ring slots
                // would play stale audio, and a note-off among the notes would leave its note
                // hanging: the next job that goes through ends every held note
                // (`JOB_DISCONTINUITY`). A job posted but finished late is no gap: its notes
                // reach the plugin, only its audio is played as input.
                Self::count(&self.shared.skipped_calls, 1);
                self.void_until = self.w + frames;
                self.pending_flags = (self.pending_flags & !JOB_NOTES) | JOB_DISCONTINUITY;
            }
        }
        self.notes.clear();
        let block = &*self.wire;
        let from = self.w - self.delay;
        let end = from + frames;
        let first = self.void_until.clamp(from, end);
        // With no deadline (a render, freewheel) the child is waited for, so the output is
        // exact; a child silent for the whole timeout fails the render.
        if self.transport.offline
            && block.done_end() < end
            && first < end
            && !block.wait_done_end(end, SYNC_TIMEOUT)
        {
            crate::audio::note_stalled_plugin(&self.name);
        }
        let back = block.done_end().min(self.w).clamp(first, end);
        let (a, b) = ((first - from) as usize, (back - from) as usize);
        block.read_output(first, &mut buffer[a * CHANNELS..b * CHANNELS]);
        // A note goes with its frame: one sent with a frame played void or late is dropped
        // with that frame's audio.
        let (sent, dropped) = (&mut self.sent, &mut self.dropped);
        block.take_notes(back, |frame, mut event| {
            if frame < first {
                return;
            }
            if sent.len() == sent.capacity() {
                *dropped += 1;
                return;
            }
            event.offset_frames = (frame - from) as u32;
            sent.push(event);
        });
        if let Some(readouts) = block.take_readouts(back) {
            readouts.apply_to(&self.shared.readouts);
        }
        Self::count(&self.shared.late_frames, end - back);
        self.w += frames;
        (a, b)
    }

    fn set_transport(&mut self, transport: &TransportInfo, playhead_samples: u64) {
        self.transport = *transport;
        self.playhead_samples = playhead_samples;
        self.pending_flags |= JOB_TRANSPORT;
    }

    /// One event for the next post, admitted as an in-process instrument's queue admits it
    /// (`note_queue::admit`); a refused one is counted as dropped. Never grows `notes`.
    fn queue(&mut self, event: TapEvent, live: bool) {
        let class = crate::note_queue::class_of_tap(&event);
        if crate::note_queue::admit(self.notes.len(), NOTE_BLOCK_CAPACITY, class) {
            self.notes.push(WireEvent::of(&event, live));
            self.pending_flags |= JOB_NOTES;
        } else {
            self.dropped += 1;
        }
    }

    /// The bypass, mute and freeze paths call this in blocks that skip the plugin: the frames
    /// in flight then belong to audio before the gap. The plugin follows edits and automation
    /// meanwhile, as in-process: pending values go out in a job of no frames.
    fn deliver_pending_params(&mut self) {
        self.void_next_call = true;
        self.post_params_only();
    }

    /// A save with no stream: the pending values reach the plugin before its state is read
    /// (`SandboxedGui::save_state` asks for it after every posted job).
    fn flush_params_offline(&mut self) {
        if let Some(seq) = self.post_params_only() {
            self.wire.wait_done(seq, SYNC_TIMEOUT);
        }
    }

    /// What is in flight is void; the plugin itself resets before the next frames. A Stop and
    /// the start of a render come here: what is in flight is cut, not played out, as the
    /// in-process reset cuts a tail.
    fn reset(&mut self) {
        self.void_until = self.w;
        self.pending_flags |= JOB_RESET;
    }

    /// Hands `f` the notes the plugin sent with the frames the last call played, offsets into
    /// that call, `D` frames after the input that made them, as the audio.
    pub(crate) fn take_output_events(&mut self, f: impl FnMut(TapEvent)) {
        self.sent.drain(..).for_each(f);
    }

    /// The events refused for want of room since the last call, here and in the child.
    fn take_dropped_events(&mut self) -> u64 {
        let child = self.wire.dropped_events();
        let new = child.saturating_sub(self.child_dropped);
        self.child_dropped = self.child_dropped.max(child);
        std::mem::take(&mut self.dropped) + new
    }
}

/// An effect hosted in a child process: its calls go through the `Pipeline`, its output plays
/// `D` frames late and void frames keep the input. A MIDI effect's notes come back with the
/// frames they belong to (`take_notes`), so its latency (the plugin's plus `D`) compensates them
/// as it does audio. The child withholds the song's swing, so a note effect that follows it (the
/// Arpeggiatore) plays straight here.
pub(crate) struct SandboxedEffect {
    pub(super) pipeline: Pipeline,
    /// A call on a stream that is not stereo, mapped to the stereo the wire carries
    /// (`process_other_channels`). Allocated once.
    stereo: Vec<f32>,
    stereo_sidechain: Vec<f32>,
    /// The notes `set_notes` handed over for the coming call, kept to pass through should it
    /// find the child dead. Allocated once.
    input: Vec<TapEvent>,
    /// The last call's frames, and the part of them (`from..to`) the plugin's output replaced;
    /// the notes sent with the rest never arrive (`take_notes`).
    last_call: CallFrames,
    /// The notes handed back (`take_notes`) and not ended yet: what a lost stretch of frames,
    /// whose note-offs went with it, has to end.
    held: HeldNotes,
    /// The child died and the notes held then were ended: from now on the slot has no note
    /// output, so a MIDI effects chain passes its notes through.
    passing: bool,
}

/// What one call played (`SandboxedEffect::last_call`).
#[derive(Clone, Copy, Default)]
struct CallFrames {
    frames: usize,
    from: usize,
    to: usize,
}

impl SandboxedEffect {
    fn new(pipeline: Pipeline) -> Self {
        Self {
            pipeline,
            stereo: vec![0.0; MAX_BLOCK_FRAMES * CHANNELS],
            stereo_sidechain: vec![0.0; MAX_BLOCK_FRAMES * CHANNELS],
            input: Vec::with_capacity(NOTE_EVENT_ROOM),
            last_call: CallFrames::default(),
            held: HeldNotes::default(),
            passing: false,
        }
    }

    /// A release for every note `held` holds, at `offset`, into `out`.
    fn release_held(held: &mut HeldNotes, offset: usize, out: &mut NoteList) {
        if held.any() {
            held.drain(|channel, key| {
                let mut release = TapEvent::release(channel, key);
                release.offset_frames = offset as u32;
                out.push(release);
            });
        }
    }

    /// A stream whose device has no stereo format (cpal falls back to another count): the
    /// wire carries stereo, mapped as `plugin_channels` maps such a stream onto a stereo port.
    /// In: channel 0 left, channel 1 (or 0 again when mono) right. Out: left and right to
    /// channels 0 and 1, their mean to the rest or to a mono stream; frames the output did not
    /// replace keep their input on every channel.
    fn process_other_channels(
        &mut self,
        buffer: &mut [f32],
        sidechain: Option<&[f32]>,
        channels: usize,
    ) -> (usize, usize) {
        let frames = (buffer.len() / channels).min(MAX_BLOCK_FRAMES);
        let mut stereo = std::mem::take(&mut self.stereo);
        let mut stereo_sidechain = std::mem::take(&mut self.stereo_sidechain);
        to_stereo(buffer, channels, &mut stereo[..frames * CHANNELS]);
        let sidechain = sidechain
            .map(|s| (s, s.len() / frames.max(1)))
            .filter(|&(_, channels)| channels > 0)
            .map(|(s, channels)| {
                let packed = &mut stereo_sidechain[..frames * CHANNELS];
                to_stereo(s, channels, packed);
                &*packed
            });
        let (a, b) = self
            .pipeline
            .run(&mut stereo[..frames * CHANNELS], sidechain);
        for frame in a..b {
            let (left, right) = (stereo[frame * CHANNELS], stereo[frame * CHANNELS + 1]);
            let out = &mut buffer[frame * channels..(frame + 1) * channels];
            let mid = (left + right) * 0.5;
            match out {
                [first, second, rest @ ..] => {
                    *first = left;
                    *second = right;
                    rest.fill(mid);
                }
                _ => out[0] = mid,
            }
        }
        self.stereo = stereo;
        self.stereo_sidechain = stereo_sidechain;
        (a, b)
    }
}

/// `src`'s frames of `channels` channels as stereo in `dst`: channels 0 and 1, channel 0 twice
/// when mono.
fn to_stereo(src: &[f32], channels: usize, dst: &mut [f32]) {
    for (frame, pair) in src
        .chunks_exact(channels)
        .zip(dst.as_chunks_mut::<CHANNELS>().0)
    {
        *pair = [frame[0], frame[1.min(channels - 1)]];
    }
}

impl Effect for SandboxedEffect {
    fn process(&mut self, buffer: &mut [f32], channels: usize, sample_rate: u32) {
        self.process_with_sidechain(buffer, None, channels, sample_rate);
    }

    fn process_with_sidechain(
        &mut self,
        buffer: &mut [f32],
        sidechain: Option<&[f32]>,
        channels: usize,
        _sample_rate: u32,
    ) {
        let (from, to) = match channels {
            0 => return,
            CHANNELS => self.pipeline.run(buffer, sidechain),
            _ => self.process_other_channels(buffer, sidechain, channels),
        };
        let frames = (buffer.len() / channels).min(MAX_BLOCK_FRAMES);
        self.last_call = CallFrames { frames, from, to };
        // Kept only for a dead call to pass through; the child has them otherwise.
        if !self.pipeline.dead_call {
            self.input.clear();
        }
    }

    fn set_transport(&mut self, transport: &TransportInfo, playhead_samples: u64) {
        self.pipeline.set_transport(transport, playhead_samples);
    }

    fn set_notes(&mut self, notes: &[TapEvent]) {
        // Never grows: the slot hands over at most `NOTE_EVENT_ROOM`.
        let pipeline = &mut self.pipeline;
        let room = NOTE_EVENT_ROOM - pipeline.notes.len();
        let notes = &notes[..notes.len().min(room)];
        pipeline.notes.extend(
            notes
                .iter()
                .map(|event| WireEvent::of(event, event.is_live())),
        );
        pipeline.pending_flags |= JOB_NOTES;
        let room = NOTE_EVENT_ROOM - self.input.len();
        self.input
            .extend_from_slice(&notes[..notes.len().min(room)]);
    }

    /// The notes the plugin sent with the frames the last call played, at their offsets into
    /// it. A note the plugin sent for input frame `F` comes back `D` frames later in ring
    /// positions (`Pipeline::run`), at `F + D - from` of the call that plays `F + D`; the
    /// slot's latency holds `D`, so compensation puts it back on `F`. The notes of frames the
    /// call did not get back (void before `from`, late from `to`) are lost with their audio,
    /// and every note handed back and held is ended at the first such frame, since its off
    /// may have been among them. A dead child's call ends what is held at frame 0 and passes
    /// the call's own notes through; from then on the slot has no note output. What the
    /// child, the ring or this list refused is counted in `out`.
    fn take_notes(&mut self, out: &mut NoteList) {
        let CallFrames { frames, from, to } = std::mem::take(&mut self.last_call);
        let held = &mut self.held;
        if from > 0 {
            Self::release_held(held, 0, out);
        }
        self.pipeline.take_output_events(|event| {
            held.follow_tap(&event);
            out.push(event);
        });
        if to < frames {
            Self::release_held(held, to, out);
        }
        if std::mem::take(&mut self.pipeline.dead_call) {
            self.passing = true;
            for event in &self.input {
                out.push(*event);
            }
        }
        self.input.clear();
        out.add_dropped(self.pipeline.take_dropped_events());
    }

    /// The plugin declares a note output (CLAP `note-ports`, VST3 an event output switched on
    /// for a MIDI effect), as the child last published it: at the load and after each restart.
    fn has_note_output(&self) -> bool {
        !self.passing && self.pipeline.wire.facts().has_note_output
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn deliver_pending_params(&mut self) {
        self.pipeline.deliver_pending_params();
    }

    fn flush_params_offline(&mut self) {
        self.pipeline.flush_params_offline();
    }

    /// Void frames keep the input: what is in flight plays as input. A reset forgets the
    /// notes handed back, as the MIDI effects stage ends them itself.
    fn reset(&mut self) {
        self.pipeline.reset();
        self.held.clear();
    }

    /// A sample-rate change: what is in flight was made at the old rate, so it is voided and
    /// the plugin reset as by `reset`. The child keeps the plugin at its load rate.
    fn reactivate(&mut self, _sample_rate: u32) -> bool {
        self.reset();
        true
    }
}

/// An instrument hosted in a child process: its event calls go to the child in the job of the
/// next `render`, which adds the child's output into the track `D` frames late; void frames,
/// and every frame once the child is dead, add silence.
pub(crate) struct SandboxedInstrument {
    pub(super) pipeline: Pipeline,
    /// The controls' cells, for the automation pass (`param_cells`).
    cells: Vec<ParamCell>,
    /// The call's frames as they cross the wire: silence in, the plugin's output back.
    /// Allocated once.
    stereo: Vec<f32>,
}

impl SandboxedInstrument {
    pub(super) fn new(pipeline: Pipeline, cells: Vec<ParamCell>) -> Self {
        Self {
            pipeline,
            cells,
            stereo: vec![0.0; MAX_BLOCK_FRAMES * CHANNELS],
        }
    }

    fn queue(&mut self, kind: TapKind, key: u8, channel: u8, a: f32, at: u32, live: bool) {
        let event = TapEvent::new(kind, key, channel & 0x0F, a, at);
        self.pipeline.queue(event, live);
    }
}

impl Instrument for SandboxedInstrument {
    fn note_on(&mut self, note: u8, velocity: u8) {
        self.note_on_at(note, velocity, 0, 0, false);
    }

    fn note_off(&mut self, note: u8) {
        self.note_off_at(note, 0, 0, 0, false);
    }

    fn note_on_at(&mut self, note: u8, velocity: u8, channel: u8, offset_frames: u32, live: bool) {
        let velocity = f32::from(velocity);
        self.queue(
            TapKind::NoteOn,
            note,
            channel,
            velocity,
            offset_frames,
            live,
        );
    }

    fn note_off_at(&mut self, note: u8, velocity: u8, channel: u8, offset_frames: u32, live: bool) {
        let velocity = f32::from(velocity);
        self.queue(
            TapKind::NoteOff,
            note,
            channel,
            velocity,
            offset_frames,
            live,
        );
    }

    fn note_expression_at(
        &mut self,
        note: u8,
        channel: u8,
        note_id: i32,
        kind: NoteExpressionKind,
        value: f32,
        offset_frames: u32,
        live: bool,
    ) {
        let mut event = TapEvent::new(
            TapKind::Expression(kind),
            note,
            channel & 0x0F,
            value,
            offset_frames,
        );
        event.note_id = note_id;
        self.pipeline.queue(event, live);
    }

    fn control_change(&mut self, cc: u8, value: u8) {
        self.control_change_at(cc, value, 0, 0, false);
    }

    fn pitch_bend(&mut self, value_14bit: u16) {
        self.pitch_bend_at(value_14bit, 0, 0, false);
    }

    fn control_change_at(
        &mut self,
        cc: u8,
        value: u8,
        channel: u8,
        offset_frames: u32,
        live: bool,
    ) {
        let (cc, value) = (cc & 0x7F, f32::from(value & 0x7F));
        self.queue(
            TapKind::ControlChange,
            cc,
            channel,
            value,
            offset_frames,
            live,
        );
    }

    fn pitch_bend_at(&mut self, value_14bit: u16, channel: u8, offset_frames: u32, live: bool) {
        let value = f32::from(value_14bit.min(0x3FFF));
        self.queue(TapKind::PitchBend, 0, channel, value, offset_frames, live);
    }

    /// Posts the queued events and silence for the call's frames, and adds what the child made
    /// of the frames `D` earlier into `output` as an in-process instrument adds its output.
    fn render(
        &mut self,
        output: &mut [f32],
        out_channels: usize,
        _sample_rate: u32,
        gain_l: f32,
        gain_r: f32,
        transport: &TransportInfo,
    ) {
        if out_channels == 0 {
            return;
        }
        let frames = (output.len() / out_channels).min(MAX_BLOCK_FRAMES);
        let stereo = &mut self.stereo[..frames * CHANNELS];
        stereo.fill(0.0);
        self.pipeline
            .set_transport(transport, transport.playhead_samples);
        let (a, b) = self.pipeline.run(stereo, None);
        for frame in a..b {
            let (l, r) = (stereo[frame * CHANNELS], stereo[frame * CHANNELS + 1]);
            let out = &mut output[frame * out_channels..(frame + 1) * out_channels];
            out[0] += l * gain_l;
            if let Some((second, rest)) = out[1..].split_first_mut() {
                *second += r * gain_r;
                let mono = (l + r) * 0.5 * (gain_l + gain_r) * 0.5;
                rest.iter_mut().for_each(|c| *c += mono);
            }
        }
    }

    /// What is in flight is void (silent); as in-process, what was queued is dropped except
    /// note-offs, and the child's instrument ends its notes in its own reset.
    fn reset(&mut self) {
        self.pipeline.notes.retain(|event| {
            event
                .tap()
                .is_some_and(|event| event.kind == TapKind::NoteOff)
        });
        self.pipeline.reset();
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn deliver_pending_params(&mut self) {
        self.pipeline.deliver_pending_params();
    }

    /// Reads a word the child writes: this runs on the audio thread.
    fn take_dropped_events(&mut self) -> u64 {
        self.pipeline.take_dropped_events()
    }

    fn flush_params_offline(&mut self) {
        self.pipeline.flush_params_offline();
    }

    /// A sample-rate change voids and resets as `reset`; the child keeps the plugin at its
    /// load rate.
    fn reactivate(&mut self, _sample_rate: u32) -> bool {
        self.reset();
        true
    }

    fn param_cells(&self) -> &[ParamCell] {
        &self.cells
    }
}
