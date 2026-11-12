//! The app's side of a sandboxed effect: `SandboxedEffect` stands in the effect chain where the
//! plugin would, posts each call's input to the host child and plays what came back one
//! pipeline delay `D` earlier (`docs/plugin-hosting.md`, sandbox). Its audio half touches only
//! the shared block's atomics, the rings and the doorbell: no allocation, no lock, no wait.

use super::link::{ControlSpec, Load, Reply, Request};
use super::wire::{CHANNELS, JOB_RESET};
use super::Host;
use crate::effects::{Effect, MAX_BLOCK_FRAMES};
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

impl Effect for SandboxedEffect {
    fn process(&mut self, buffer: &mut [f32], channels: usize, _sample_rate: u32) {
        if channels != CHANNELS {
            return;
        }
        let frames = (buffer.len() / CHANNELS) as u64;
        let block = &*self.host.wire;
        if std::mem::take(&mut self.void_next_call) {
            self.void_until = self.w;
        }
        match block.post(self.w, buffer, 0, self.pending_flags) {
            Some(_) => self.pending_flags = 0,
            None => {
                // These frames never reach the child; reading their ring slots would play
                // stale audio.
                self.skipped_calls += 1;
                self.void_until = self.w + frames;
            }
        }
        let from = self.w - self.delay;
        let end = from + frames;
        let first = self.void_until.clamp(from, end);
        let back = block.done_end().min(self.w).clamp(first, end);
        let (a, b) = ((first - from) as usize, (back - from) as usize);
        block.read_output(first, &mut buffer[a * CHANNELS..b * CHANNELS]);
        self.late_frames += end - back;
        self.w += frames;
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
