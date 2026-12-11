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
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::api::{self, JackApi, JackPort, PORT_IS_INPUT, PORT_IS_PHYSICAL};
use super::client::Client;
use super::input::JackInputs;
use super::output::JackOutputs;
use super::ports::{links_to_restore, outputs_lost, playback_targets, remembered, LinkSnapshot};
use crate::audio_backend::worker_context::{CallbackPriority, WorkerContext, WorkerContextKind};
use crate::audio_backend::{
    AudioStream, ExtraOutput, ExtraOutputsError, FrameClock, OutputLinks, Process, Relink,
    StreamEvents, StreamFormat,
};
use crate::effects::MAX_BLOCK_FRAMES;
use crate::lock::LockIgnorePoison;

pub const OUT_CHANNELS: usize = 2;

/// What the process callback alone touches.
pub struct AudioSide {
    pub process: Box<dyn Process>,
    /// `MAX_BLOCK_FRAMES * OUT_CHANNELS` samples, never resized.
    pub interleaved: Vec<f32>,
    pub tid_sent: bool,
    pub tid_tx: SyncSender<i32>,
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
    /// Blocks bigger than `MAX_BLOCK_FRAMES` (the interleave buffer is sized for it at open),
    /// answered with silence; the first one is reported.
    pub refused_blocks: AtomicU64,
    /// The rate the sample-rate callback last announced (0 before one); a value other than
    /// `sample_rate`, new since the last announcement, asks for one rebuild.
    pub announced_rate: AtomicU32,
    /// The server's shutdown callback ran: no callback follows and the client must not be
    /// deactivated, only closed.
    pub dead: AtomicBool,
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
            freewheeling: AtomicBool::new(false),
        }
    }
}

/// The ports beyond `out_1`/`out_2` that belong to the backend and outlive any one stream.
#[derive(Clone)]
pub struct DynamicPorts {
    pub inputs: Arc<JackInputs>,
    pub outputs: Arc<JackOutputs>,
}

/// The user data of every callback. Owned by the stream; freed only after the client closed.
pub struct ProcessState {
    pub shared: Shared,
    /// Touched by the process callback only; JACK never runs two process cycles at once.
    audio: UnsafeCell<AudioSide>,
    pub api: &'static JackApi,
    pub client: super::api::JackClient,
    pub ports: [JackPort; OUT_CHANNELS],
    /// The capture devices the process callback feeds before the engine's block.
    pub inputs: Arc<JackInputs>,
    /// The extra output ports the process callback hands the engine's block.
    pub outputs: Arc<JackOutputs>,
}

// SAFETY: `audio` is used by the one process thread; everything else is atomics, `Arc`s of
// `Send + Sync` types, and handles JACK allows any thread to use.
unsafe impl Send for ProcessState {}
unsafe impl Sync for ProcessState {}

impl ProcessState {
    pub fn new(
        shared: Shared,
        process: Box<dyn Process>,
        tid_tx: SyncSender<i32>,
        api: &'static JackApi,
        client: super::api::JackClient,
        ports: [JackPort; OUT_CHANNELS],
        dynamic: DynamicPorts,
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
            inputs: dynamic.inputs,
            outputs: dynamic.outputs,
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
    /// Link ports to the default sink (or the remembered routing) on `start`.
    auto_connect: bool,
    /// The backend's memory of the last stream's routing: read at `start`, written before
    /// every deactivate. Never saved to disk (patchbays own that).
    links: Arc<Mutex<Option<LinkSnapshot>>>,
    /// Between a successful `start` and `stop`: the only time the ports have links to save.
    active: bool,
    /// The quantum this stream forced on the server; it reverts only when the client closes.
    forced: Option<u32>,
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
        auto_connect: bool,
        links: Arc<Mutex<Option<LinkSnapshot>>>,
    ) -> Self {
        Self {
            format,
            worker_context,
            client: Some(client),
            state: NonNull::from(Box::leak(state)),
            auto_connect,
            links,
            active: false,
            forced: None,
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

    pub(super) fn state(&self) -> &ProcessState {
        // SAFETY: alive until `Drop`.
        unsafe { &*self.state.as_ptr() }
    }

    /// Records the links on our ports into the backend's memory. Before every deactivate. A
    /// stream whose links were lost leaves the memory as it was (`ports::remembered`).
    fn remember_links(&mut self) {
        if !self.active || self.shared().dead.load(Ordering::Acquire) {
            return;
        }
        self.active = false;
        let st = self.state();
        let mut taken = Vec::new();
        for (i, port) in st.ports.iter().enumerate() {
            for other in api::connections_of(st.api, st.client, *port) {
                taken.push((i, other));
            }
        }
        let mut memory = self.links.lock_ignore_poison();
        *memory = remembered(memory.take(), LinkSnapshot(taken));
    }

    /// Links our ports as `links_to_restore` says, retrying a refused link for 2 s (the
    /// server must have seen the new port). On `start`.
    pub(super) fn connect_links(&self) {
        self.link_outputs(Duration::from_secs(2));
    }

    /// One pass over the links `links_to_restore` plans, each refused link retried until
    /// `wait` has passed; a target that left (an unplugged device) is skipped at once, named.
    fn link_outputs(&self, wait: Duration) -> Relink {
        let st = self.state();
        let default = playback_targets(
            &|name| api::port_exists(st.api, st.client, name),
            &api::port_list(st.api, st.client, PORT_IS_INPUT | PORT_IS_PHYSICAL),
        );
        // One listing for every target. A name the listing shows in another form still
        // resolves by name.
        let listed = api::port_list(st.api, st.client, PORT_IS_INPUT);
        let present = |target: &[u8]| {
            listed.iter().any(|(name, _)| name == target)
                || std::str::from_utf8(target)
                    .is_ok_and(|name| api::port_exists(st.api, st.client, name))
        };
        let snapshot = self.links.lock_ignore_poison().clone();
        let plan = links_to_restore(snapshot.as_ref(), &default, &present);
        for target in &plan.gone {
            eprintln!(
                "JACK: link target {} is gone, skipped",
                String::from_utf8_lossy(target)
            );
        }
        if plan.links.is_empty() {
            return Relink::NotLinked {
                why: "no playback device found".to_string(),
            };
        }
        let mut linked: Vec<String> = Vec::new();
        let mut refused = None;
        for (i, target) in &plan.links {
            let Some(port) = st.ports.get(*i) else {
                continue;
            };
            let ours = api::port_full_name(st.api, *port);
            match api::connect_with_wait(st.api, st.client, &ours, target, wait) {
                Ok(()) => {
                    // Named by client: "system", not "system:playback_1, system:playback_2".
                    let target = String::from_utf8_lossy(target);
                    let client = target.split(':').next().unwrap_or(&target).to_string();
                    if !linked.contains(&client) {
                        linked.push(client);
                    }
                }
                Err(e) => {
                    eprintln!("{e}");
                    refused = Some(e);
                }
            }
        }
        match (linked.is_empty(), refused) {
            (false, _) => Relink::Linked {
                to: linked.join(", "),
            },
            (true, why) => Relink::NotLinked {
                why: why.unwrap_or_else(|| "no playback device found".to_string()),
            },
        }
    }

    /// Re-applies the quantum the user chose to a stream opened after a rebuild.
    pub(super) fn reapply_buffer(&mut self, frames: Option<u32>) -> Result<(), String> {
        self.request_buffer_frames(frames).map(|_| ())
    }
}

/// A buffer request: `Some(n)` forces the quantum through `set` (non-zero is a refusal);
/// `None` asks nothing, the server's quantum stays what it is.
pub(super) fn apply_buffer_request(
    forced: &mut Option<u32>,
    frames: Option<u32>,
    set: &mut dyn FnMut(u32) -> i32,
) -> Result<bool, String> {
    if let Some(n) = frames {
        match set(n) {
            0 => *forced = Some(n),
            code => return Err(format!("JACK refused a buffer of {n} frames ({code})")),
        }
    }
    Ok(true)
}

impl AudioStream for JackStream {
    fn format(&self) -> &StreamFormat {
        &self.format
    }

    fn observed_block_frames(&self) -> Option<u32> {
        self.shared().observed()
    }

    fn start(&mut self) -> Result<(), String> {
        self.client.as_ref().ok_or("JACK: closed")?.activate()?;
        self.active = true;
        if self.auto_connect {
            self.connect_links();
        }
        self.state().inputs.connect_all();
        self.state().outputs.connect_all();
        Ok(())
    }

    fn stop(&mut self) -> Result<(), String> {
        if self.shared().dead.load(Ordering::Acquire) {
            return Ok(());
        }
        self.remember_links();
        self.client.as_ref().ok_or("JACK: closed")?.deactivate()
    }

    fn worker_context(&self) -> WorkerContext {
        self.worker_context.clone()
    }

    fn callback_priority(&self) -> Option<Arc<CallbackPriority>> {
        match &self.worker_context.kind {
            WorkerContextKind::Realtime { priority } => Some(priority.clone()),
            WorkerContextKind::Test => None,
        }
    }

    fn backend_threads(&self) -> usize {
        0
    }

    fn freewheeling(&self) -> bool {
        self.shared().freewheeling.load(Ordering::Relaxed)
    }

    fn request_buffer_frames(&mut self, frames: Option<u32>) -> Result<bool, String> {
        let client = self.client.as_ref().ok_or("JACK: closed")?;
        apply_buffer_request(&mut self.forced, frames, &mut |n| client.set_buffer_size(n))
    }

    fn applies_buffer_requests(&self) -> bool {
        true
    }

    fn buffer_force_active(&self) -> bool {
        self.forced.is_some()
    }

    fn set_extra_outputs(&mut self, outputs: &[ExtraOutput]) -> Result<(), ExtraOutputsError> {
        self.state()
            .outputs
            .set(outputs)
            .map_err(ExtraOutputsError::Failed)
    }

    /// Only the main pair: the extra outputs keep the links their Bus asked for.
    fn output_links(&self) -> OutputLinks {
        if !self.auto_connect || !self.active || self.shared().dead.load(Ordering::Acquire) {
            return OutputLinks::Unchecked;
        }
        let st = self.state();
        let counts: Vec<usize> = st
            .ports
            .iter()
            .map(|port| api::connections_of(st.api, st.client, *port).len())
            .collect();
        match outputs_lost(&counts) {
            true => OutputLinks::Lost,
            false => OutputLinks::Linked,
        }
    }

    fn output_hardware(&self) -> Option<String> {
        if !self.active || self.shared().dead.load(Ordering::Acquire) {
            return None;
        }
        let st = self.state();
        let linked: Vec<String> = st
            .ports
            .iter()
            .flat_map(|port| api::connections_of(st.api, st.client, *port))
            .map(|name| String::from_utf8_lossy(&name).into_owned())
            .collect();
        let physical = api::port_list(st.api, st.client, PORT_IS_INPUT | PORT_IS_PHYSICAL);
        super::output::describe_linked(&super::output::group_playback(&physical), &linked)
    }

    fn relink_outputs(&self, wait: Duration) -> Relink {
        if !self.auto_connect || !self.active || self.shared().dead.load(Ordering::Acquire) {
            return Relink::Unsupported;
        }
        self.link_outputs(wait)
    }
}

impl Drop for JackStream {
    fn drop(&mut self) {
        // Deactivate, close (no callback runs after), and only then free the state they use.
        // After the server's shutdown callback the deactivate would talk to a dead server, so
        // only the close runs.
        self.remember_links();
        if let Some(client) = self.client.take() {
            if !self.shared().dead.load(Ordering::Acquire) {
                let _ = client.deactivate();
            }
            // No callback runs now; the input ports die with the client.
            let server_gone = self.shared().dead.load(Ordering::Acquire);
            self.state().inputs.detach(client.handle(), server_gone);
            self.state().outputs.detach(client.handle());
            drop(client);
        }
        // SAFETY: made by `Box::leak` in `new`, freed once, after the client closed.
        drop(unsafe { Box::from_raw(self.state.as_ptr()) });
    }
}
