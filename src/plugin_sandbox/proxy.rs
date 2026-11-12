//! The app's side of a sandboxed effect: `SandboxedEffect` stands in the effect chain where the
//! plugin would, posts each call's input, sidechain, transport and notes to the host child and
//! plays what came back one pipeline delay `D` earlier (`docs/plugin-hosting.md`, sandbox). Its
//! audio half touches only the shared block's atomics, the rings and the doorbell: no
//! allocation, no lock, no wait.

use super::link::{ControlSpec, Load, Reply, Request};
use super::wire::{Replay, CHANNELS, JOB_NOTES, JOB_RESET, JOB_TRANSPORT};
use super::Host;
use crate::effects::{Effect, MAX_BLOCK_FRAMES};
use crate::instrument::TransportInfo;
use crate::note_input::NOTE_EVENT_ROOM;
use crate::note_log::TapEvent;
use crate::plugin_source::{Instantiated, PluginFacts, PluginSource, SavedPluginState};
use std::time::Duration;

/// `D` when the stream's block size is not known yet.
pub(crate) const DEFAULT_DELAY_FRAMES: u32 = 1024;

/// How long a child gets to load its plugin; a big library takes seconds.
const LOAD_TIMEOUT: Duration = Duration::from_secs(30);

/// Loads `source` as an effect in a host child of its own, with the output `stream_block`
/// frames (the stream's block size, else `DEFAULT_DELAY_FRAMES`) behind the input. The
/// effect's controls are the plugin's own, as declared; its latency is the plugin's alone.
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
    let Reply::Instantiated(reply) = host
        .request(&request, LOAD_TIMEOUT)
        .map_err(|e| format!("the plugin host did not answer: {e}"))?;
    let loaded = reply?;
    let delay = stream_block
        .unwrap_or(DEFAULT_DELAY_FRAMES)
        .clamp(1, MAX_BLOCK_FRAMES as u32);
    Ok(Instantiated {
        plugin: Box::new(SandboxedEffect::new(host, delay)),
        controls: loaded.controls.iter().map(ControlSpec::control).collect(),
        state_refused: loaded.state_refused,
        native_gui: None,
        facts: PluginFacts {
            latency: loaded.latency,
            ..Default::default()
        },
    })
}

/// An effect hosted in a child process. Ring positions count frames from `D`: a call's input
/// goes to the ring at `w` and its output is read from `w - D`, so the plugin's output reaches
/// the chain `D` frames late.
pub(crate) struct SandboxedEffect {
    /// Dropped (on the GUI thread, as every audio half is) it kills and reaps the child.
    host: Host,
    /// The ring position of the next call's first frame.
    w: u64,
    /// The pipeline delay `D`, fixed for the proxy's life.
    delay: u64,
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
    /// Frames that were not back from the child in time and played as input.
    late_frames: u64,
    /// Calls not posted because the child was a whole ring behind.
    skipped_calls: u64,
}

impl SandboxedEffect {
    fn new(host: Host, delay: u32) -> Self {
        let delay = u64::from(delay);
        Self {
            host,
            w: delay,
            delay,
            void_until: delay,
            pending_flags: 0,
            transport: TransportInfo::default(),
            playhead_samples: 0,
            notes: Vec::with_capacity(NOTE_EVENT_ROOM),
            stereo: vec![0.0; MAX_BLOCK_FRAMES * CHANNELS],
            stereo_sidechain: vec![0.0; MAX_BLOCK_FRAMES * CHANNELS],
            void_next_call: false,
            late_frames: 0,
            skipped_calls: 0,
        }
    }

    /// Waits (test only) until the child has finished every posted job.
    #[cfg(test)]
    pub(crate) fn settle(&self) {
        let block = &self.host.wire;
        let until = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            let seen = block.result_bell.value();
            if block.done_seq() >= block.posted() {
                return;
            }
            assert!(std::time::Instant::now() < until, "the child stopped");
            block.result_bell.wait(seen, Duration::from_millis(100));
        }
    }

    #[cfg(test)]
    pub(crate) fn host(&self) -> &Host {
        &self.host
    }

    #[cfg(test)]
    pub(crate) fn late_frames(&self) -> u64 {
        self.late_frames
    }

    #[cfg(test)]
    pub(crate) fn skipped_calls(&self) -> u64 {
        self.skipped_calls
    }
}

impl SandboxedEffect {
    /// One stereo call: posts it and plays what is back of the frames `D` earlier. Returns the
    /// frames of `buffer` the plugin's output replaced; the rest keep the input (void or late).
    fn process_stereo(&mut self, buffer: &mut [f32], sidechain: Option<&[f32]>) -> (usize, usize) {
        let frames = (buffer.len() / CHANNELS) as u64;
        let block = &*self.host.wire;
        if std::mem::take(&mut self.void_next_call) {
            self.void_until = self.w;
        }
        let replay = Replay {
            flags: self.pending_flags,
            transport: self.transport,
            playhead_samples: self.playhead_samples,
            sidechain,
            notes: &self.notes,
        };
        match block.post(self.w, buffer, 0, &replay) {
            Some(_) => self.pending_flags = 0,
            None => {
                // These frames and their notes never reach the child; reading their ring slots
                // would play stale audio.
                self.skipped_calls += 1;
                self.void_until = self.w + frames;
                self.pending_flags &= !JOB_NOTES;
            }
        }
        self.notes.clear();
        let from = self.w - self.delay;
        let end = from + frames;
        let first = self.void_until.clamp(from, end);
        let back = block.done_end().min(self.w).clamp(first, end);
        let (a, b) = ((first - from) as usize, (back - from) as usize);
        block.read_output(first, &mut buffer[a * CHANNELS..b * CHANNELS]);
        self.late_frames += end - back;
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
    /// in flight then belong to audio before the gap.
    fn deliver_pending_params(&mut self) {
        self.void_next_call = true;
    }

    /// What is in flight plays as input; the plugin itself resets before the next frames.
    fn reset(&mut self) {
        self.void_until = self.w;
        self.pending_flags |= JOB_RESET;
    }
}
