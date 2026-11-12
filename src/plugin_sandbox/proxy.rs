//! The app's side of a sandboxed effect: `SandboxedEffect` stands in the effect chain where the
//! plugin would, posts each call's input, sidechain, transport, notes and parameter values to
//! the host child and plays what came back one pipeline delay `D` earlier
//! (`docs/plugin-hosting.md`, sandbox). Its audio half touches only the shared block's atomics,
//! the rings and the doorbell: no allocation, no lock, and no wait but in a block with no
//! deadline (`TransportInfo::offline`). Once the block is marked dead it plays its input.

use super::gui::SandboxedGui;
use super::link::{ControlSpec, Load, Reply, Request};
use super::wire::{
    Replay, Wire, WireParam, CHANNELS, JOB_DISCONTINUITY, JOB_FLUSH_ONLY, JOB_NOTES, JOB_RESET,
    JOB_TRANSPORT, PARAM_GESTURE_BEGIN, PARAM_GESTURE_END, PARAM_HEARD, PARAM_VALUE,
};
use super::{Host, SYNC_TIMEOUT};
use crate::atomic_value::{AtomicF32, HeardSlot};
use crate::effects::{Effect, EffectControl, MAX_BLOCK_FRAMES};
use crate::instrument::TransportInfo;
use crate::note_input::NOTE_EVENT_ROOM;
use crate::note_log::TapEvent;
use crate::param_mirror::{InFlight, ParamEvent, ParamMirror};
use crate::plugin_source::{Instantiated, PluginFacts, PluginSource, SavedPluginState};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// `D` when the stream's block size is not known yet.
pub(crate) const DEFAULT_DELAY_FRAMES: u32 = 1024;

/// How long a child gets to load its plugin; a big library takes seconds.
const LOAD_TIMEOUT: Duration = Duration::from_secs(30);

/// Loads `source` as an effect in a host child of its own, with the output `stream_block`
/// frames (the stream's block size, else `DEFAULT_DELAY_FRAMES`) behind the input. The
/// effect's controls are the plugin's own, as declared, and its main-thread half is a
/// `SandboxedGui`; its latency is the plugin's plus that delay, so delay compensation lines it
/// up as any latent plugin.
pub(super) fn instantiate_effect(
    source: &PluginSource,
    display_name: &str,
    sample_rate: u32,
    state: Option<&SavedPluginState>,
    stream_block: Option<u32>,
) -> Result<Instantiated<Box<dyn Effect>>, String> {
    let mut host = Host::start().map_err(|e| format!("the plugin host did not start: {e}"))?;
    let request = Request::Instantiate(Load {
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
    let delay = stream_block
        .unwrap_or(DEFAULT_DELAY_FRAMES)
        .clamp(1, MAX_BLOCK_FRAMES as u32);
    let controls: Vec<EffectControl> = loaded.controls.iter().map(ControlSpec::control).collect();
    let params = ParamLink::new(&controls);
    let last_state = match state {
        Some(state) => Some(state.clone()),
        None => loaded.state.and_then(|bytes| source.decode_state(bytes)),
    };
    let latency = loaded.latency + delay;
    let shared = Arc::new(Shared {
        delay: AtomicU32::new(delay),
        ..Default::default()
    });
    let effect = SandboxedEffect::new(
        host.wire.clone(),
        shared.clone(),
        display_name,
        params.clone(),
        &controls,
    );
    let gui = SandboxedGui::new(
        host,
        source.clone(),
        params,
        loaded.latency,
        shared,
        last_state,
    );
    Ok(Instantiated {
        plugin: Box::new(effect),
        controls,
        state_refused: loaded.state_refused,
        native_gui: Some(Box::new(gui)),
        facts: PluginFacts {
            latency,
            ..Default::default()
        },
    })
}

/// What both halves of a sandboxed effect know of its parameters.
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
    fn new(controls: &[EffectControl]) -> Self {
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
/// latency includes, and what the child cost in audio, which the dropout counters add.
#[derive(Default)]
pub(super) struct Shared {
    /// `D`. It only grows, to a call longer than it (`process_stereo`).
    pub delay: AtomicU32,
    /// Frames that played as input because the live child was late.
    pub late_frames: AtomicU64,
    /// Calls not posted because the child was a whole ring behind.
    pub skipped_calls: AtomicU64,
}

/// An effect hosted in a child process. Ring positions count frames from `D`: a call's input
/// goes to the ring at `w` and its output is read from `w - D`, so the plugin's output reaches
/// the chain `D` frames late.
pub(crate) struct SandboxedEffect {
    /// The block shared with the child, which the main-thread half (`SandboxedGui`) owns.
    wire: Arc<Wire>,
    /// The ring position of the next call's first frame.
    w: u64,
    /// The pipeline delay `D`. It only grows, to a call longer than it (`process_stereo`).
    delay: u64,
    /// `delay` and the losses, for the main-thread half.
    shared: Arc<Shared>,
    /// The plugin's name, for a render that fails waiting for it.
    name: Arc<str>,
    /// Frames before this position are void: they play the input in place (priming, and what
    /// was in flight at a reset or a skipped stretch).
    void_until: u64,
    /// Job flags waiting for the next post.
    pending_flags: u32,
    /// The latest `set_transport`, sent with the next post (`JOB_TRANSPORT`).
    transport: TransportInfo,
    playhead_samples: u64,
    /// What `set_notes` handed over since the last post (`JOB_NOTES`). Allocated once.
    notes: Vec<TapEvent>,
    /// A call on a stream that is not stereo, mapped to the stereo the wire carries
    /// (`process_other_channels`). Allocated once.
    stereo: Vec<f32>,
    stereo_sidechain: Vec<f32>,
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

impl SandboxedEffect {
    fn new(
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
            stereo: vec![0.0; MAX_BLOCK_FRAMES * CHANNELS],
            stereo_sidechain: vec![0.0; MAX_BLOCK_FRAMES * CHANNELS],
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
}

impl SandboxedEffect {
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

    /// One stereo call: posts it and plays what is back of the frames `D` earlier. Returns the
    /// frames of `buffer` the plugin's output replaced; the rest keep the input (void or late).
    fn process_stereo(&mut self, buffer: &mut [f32], sidechain: Option<&[f32]>) -> (usize, usize) {
        let frames = (buffer.len() / CHANNELS) as u64;
        if self.wire.is_dead() {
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
        Self::count(&self.shared.late_frames, end - back);
        self.w += frames;
        (a, b)
    }

    /// A stream whose device has no stereo format (cpal falls back to another count): the
    /// wire carries stereo, mapped as `ClapEffect` maps such a stream onto a stereo plugin.
    /// In: channel 0 left, channel 1 (or 0 again when mono) right. Out: left and right to
    /// channels 0 and 1, their mean to the rest; frames the output did not replace keep their
    /// input on every channel.
    fn process_other_channels(
        &mut self,
        buffer: &mut [f32],
        sidechain: Option<&[f32]>,
        channels: usize,
    ) {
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
        let (a, b) = self.process_stereo(&mut stereo[..frames * CHANNELS], sidechain);
        for frame in a..b {
            let (left, right) = (stereo[frame * CHANNELS], stereo[frame * CHANNELS + 1]);
            let out = &mut buffer[frame * channels..(frame + 1) * channels];
            out[0] = left;
            if let Some((second, rest)) = out[1..].split_first_mut() {
                *second = right;
                rest.fill((left + right) * 0.5);
            }
        }
        self.stereo = stereo;
        self.stereo_sidechain = stereo_sidechain;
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
        match channels {
            0 => {}
            CHANNELS => {
                self.process_stereo(buffer, sidechain);
            }
            _ => self.process_other_channels(buffer, sidechain, channels),
        }
    }

    fn set_transport(&mut self, transport: &TransportInfo, playhead_samples: u64) {
        self.transport = *transport;
        self.playhead_samples = playhead_samples;
        self.pending_flags |= JOB_TRANSPORT;
    }

    fn set_notes(&mut self, notes: &[TapEvent]) {
        // Never grows: the slot hands over at most `NOTE_EVENT_ROOM`.
        let room = NOTE_EVENT_ROOM - self.notes.len();
        self.notes
            .extend_from_slice(&notes[..notes.len().min(room)]);
        self.pending_flags |= JOB_NOTES;
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    /// The bypass, mute and freeze paths call this in blocks that skip `process`: the frames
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

    /// What is in flight plays as input; the plugin itself resets before the next frames. A
    /// Stop (the chain's panic pass) and the start of a render come here: what is in flight is
    /// cut, not played out, as the in-process reset cuts a tail.
    fn reset(&mut self) {
        self.void_until = self.w;
        self.pending_flags |= JOB_RESET;
    }

    /// A sample-rate change: what is in flight was made at the old rate, so it is voided and
    /// the plugin reset as by `reset`. The child keeps the plugin at its load rate.
    fn reactivate(&mut self, _sample_rate: u32) -> bool {
        self.reset();
        true
    }
}
