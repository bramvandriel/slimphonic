//! A running JACK stream: the state every callback shares, and the `AudioStream` that owns it.
//!
//! Real time: JACK says its process thread is real-time, but on pipewire-jack it is the
//! `pw-data-loop` and stays `SCHED_OTHER` unless this process raises it (J0 finding 1), so
//! the first callback sends its thread id to `raise_audio_thread_priority_async`, as the cpal
//! stream does. Nothing JACK reports about real time (`jack_is_realtime` and friends) is
//! trusted: the raise is verified against the kernel by `rt_priority`.

use std::cell::UnsafeCell;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;

use super::api::{JackApi, JackPort};
use super::client::Client;
use crate::audio_backend::worker_context::WorkerContext;
use crate::audio_backend::{AudioStream, FrameClock, Process, StreamEvents, StreamFormat};

/// The largest block the process callback renders; the interleave buffer is sized for it at
/// open. A bigger quantum is refused (silence, counted), never allocated for.
pub const MAX_BLOCK_FRAMES: usize = 8192;
pub const OUT_CHANNELS: usize = 2;

/// What the process callback alone touches.
pub struct AudioSide {
    pub process: Box<dyn Process>,
    /// `MAX_BLOCK_FRAMES * OUT_CHANNELS` samples, never resized.
    pub interleaved: Vec<f32>,
    pub tid_sent: bool,
    pub tid_tx: Sender<i32>,
}

/// What any callback may read or write: atomics and handles, no interior the process
/// callback mutates.
pub struct Shared {
    pub clock: Arc<FrameClock>,
    pub events: Arc<dyn StreamEvents>,
    pub sample_rate: u32,
    /// 0 until the buffer-size callback has run.
    pub observed_frames: AtomicU32,
    /// The playback latency range's `max` of our first port, from the latency callback.
    pub output_latency_frames: AtomicU32,
    /// Blocks bigger than `MAX_BLOCK_FRAMES`, answered with silence.
    pub refused_blocks: AtomicU64,
    /// The rate the sample-rate callback last announced (0 before one); a value other than
    /// `sample_rate`, new since the last announcement, asks for one rebuild.
    pub announced_rate: AtomicU32,
    /// The server's shutdown callback ran: no callback follows and the client must not be
    /// deactivated, only closed.
    pub dead: AtomicBool,
    /// Ports registered or unregistered on the server, counted; J1c1 reads it.
    #[allow(dead_code)] // read by J1c1
    pub port_registrations: AtomicU64,
    /// The server is in freewheel mode (set by its callback).
    pub freewheeling: AtomicBool,
}

impl Shared {
    /// The quantum the buffer-size callback announced; `None` before it ran.
    pub fn observed(&self) -> Option<u32> {
        match self.observed_frames.load(Ordering::Relaxed) {
            0 => None,
            n => Some(n),
        }
    }

    pub fn new(clock: Arc<FrameClock>, events: Arc<dyn StreamEvents>, sample_rate: u32) -> Self {
        Self {
            clock,
            events,
            sample_rate,
            observed_frames: AtomicU32::new(0),
            output_latency_frames: AtomicU32::new(0),
            refused_blocks: AtomicU64::new(0),
            announced_rate: AtomicU32::new(0),
            dead: AtomicBool::new(false),
            port_registrations: AtomicU64::new(0),
            freewheeling: AtomicBool::new(false),
        }
    }
}

/// The user data of every callback. Owned by the stream; freed only after the client closed.
pub struct ProcessState {
    pub shared: Shared,
    /// Touched by the process callback only; JACK never runs two process cycles at once.
    audio: UnsafeCell<AudioSide>,
    pub api: &'static JackApi,
    pub client: super::api::JackClient,
    pub ports: [JackPort; OUT_CHANNELS],
}

// SAFETY: `audio` is used by the one process thread; everything else is atomics, `Arc`s of
// `Send + Sync` types, and handles JACK allows any thread to use.
unsafe impl Send for ProcessState {}
unsafe impl Sync for ProcessState {}

impl ProcessState {
    pub fn new(
        shared: Shared,
        process: Box<dyn Process>,
        tid_tx: Sender<i32>,
        api: &'static JackApi,
        client: super::api::JackClient,
        ports: [JackPort; OUT_CHANNELS],
    ) -> Self {
        Self {
            shared,
            audio: UnsafeCell::new(AudioSide {
                process,
                interleaved: vec![0.0; MAX_BLOCK_FRAMES * OUT_CHANNELS],
                tid_sent: false,
                tid_tx,
            }),
            api,
            client,
            ports,
        }
    }

    /// The process side.
    ///
    /// # Safety
    /// Only the process callback calls this, never twice at once.
    #[allow(clippy::mut_from_ref)]
    pub unsafe fn audio(&self) -> &mut AudioSide {
        &mut *self.audio.get()
    }
}

/// A JACK client with two output ports and its process callback.
pub struct JackStream {
    format: StreamFormat,
    worker_context: WorkerContext,
    /// Closed (dropped) before `state`, in `Drop`.
    client: Option<Client>,
    state: NonNull<ProcessState>,
}

// SAFETY: `state` is only shared with JACK's callbacks (which it is `Sync` for) and freed in
// `Drop`; the client handle is used from the owning thread.
unsafe impl Send for JackStream {}

impl JackStream {
    pub fn new(
        format: StreamFormat,
        worker_context: WorkerContext,
        client: Client,
        state: Box<ProcessState>,
    ) -> Self {
        Self {
            format,
            worker_context,
            client: Some(client),
            state: NonNull::from(Box::leak(state)),
        }
    }

    /// The pointer every callback receives.
    pub fn state_ptr(&self) -> *mut ProcessState {
        self.state.as_ptr()
    }

    pub fn shared(&self) -> &Shared {
        // SAFETY: alive until `Drop`.
        unsafe { &(*self.state.as_ptr()).shared }
    }

    pub fn client(&self) -> &Client {
        self.client.as_ref().expect("open until dropped")
    }

    /// The name the server gave the client.
    #[cfg(test)]
    pub fn client_name(&self) -> String {
        self.client().name()
    }

    /// Blocks answered with silence because the quantum exceeded `MAX_BLOCK_FRAMES`.
    #[allow(dead_code)] // the live tests and J1c2's report read it
    pub fn refused_blocks(&self) -> u64 {
        self.shared().refused_blocks.load(Ordering::Relaxed)
    }
}

impl AudioStream for JackStream {
    fn format(&self) -> &StreamFormat {
        &self.format
    }

    fn observed_block_frames(&self) -> Option<u32> {
        self.shared().observed()
    }

    fn start(&mut self) -> Result<(), String> {
        self.client.as_ref().ok_or("JACK: closed")?.activate()
    }

    fn stop(&mut self) -> Result<(), String> {
        if self.shared().dead.load(Ordering::Acquire) {
            return Ok(());
        }
        self.client.as_ref().ok_or("JACK: closed")?.deactivate()
    }

    fn worker_context(&self) -> WorkerContext {
        self.worker_context.clone()
    }

    fn backend_threads(&self) -> usize {
        0
    }

    fn freewheeling(&self) -> bool {
        self.shared().freewheeling.load(Ordering::Relaxed)
    }
}

impl Drop for JackStream {
    fn drop(&mut self) {
        // Deactivate, close (no callback runs after), and only then free the state they use.
        // After the server's shutdown callback the deactivate would talk to a dead server, so
        // only the close runs.
        if let Some(client) = self.client.take() {
            if !self.shared().dead.load(Ordering::Acquire) {
                let _ = client.deactivate();
            }
            drop(client);
        }
        // SAFETY: made by `Box::leak` in `new`, freed once, after the client closed.
        drop(unsafe { Box::from_raw(self.state.as_ptr()) });
    }
}
