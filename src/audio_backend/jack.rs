//! The JACK backend (pipewire-jack today), loaded by hand from `libjack.so.0`: a client with
//! two output ports whose process callback runs the engine's blocks. Starting the stream links
//! the ports to the default sink, or restores the routing the previous stream had.

use std::sync::{Arc, Mutex};

use super::auto::BackendReport;
use super::worker_context::{next_generation, CallbackPriority, WorkerContext, WorkerContextKind};
use super::{
    AudioBackend, AudioStream, DeviceInfo, OutputDevice, StreamCallbacks, StreamFormat,
    StreamRequest,
};
use crate::audio_input::AudioInputBackend;
use crate::lock::LockIgnorePoison;

mod api;
#[cfg(test)]
mod bench;
mod callbacks;
mod client;
mod input;
#[cfg(test)]
mod live_tests;
mod output;
mod ports;
mod stream;
#[cfg(test)]
mod tests;

use client::Client;
pub use client::ClientKind;
use input::{JackInputBackend, JackInputs};
use output::JackOutputs;
use stream::{DynamicPorts, JackStream, ProcessState, Shared, OUT_CHANNELS};

pub struct JackBackend {
    /// The capture ports as inputs; shared with every stream this backend opens.
    inputs: Arc<JackInputs>,
    input: Arc<JackInputBackend>,
    /// The extra output ports; they outlive any one stream.
    outputs: Arc<JackOutputs>,
    /// What the last successful open learned about the server, for the report.
    server: Mutex<Option<String>>,
    /// Who opens the stream's client (decides its name).
    kind: ClientKind,
    /// Whether the stream links its ports (the default sink, or the remembered routing).
    auto_connect: bool,
    /// The last stream's routing, handed to the next one this process opens.
    last_links: Arc<Mutex<Option<ports::LinkSnapshot>>>,
}

impl JackBackend {
    /// Loads libjack and proves a client opens; the error is the start-up error the user sees.
    pub fn new(kind: ClientKind, auto_connect: bool) -> Result<Self, String> {
        let (inputs, input) = Self::input_pair();
        let backend = Self {
            inputs,
            input,
            outputs: JackOutputs::new(),
            server: Mutex::new(None),
            kind,
            auto_connect,
            last_links: Arc::new(Mutex::new(None)),
        };
        backend.probe()?;
        Ok(backend)
    }

    /// A backend whose library loaded but whose server may not run yet: an `open` reports the
    /// server error, so the Audio popup can offer JACK before a server is up.
    pub fn without_server_probe(kind: ClientKind, auto_connect: bool) -> Result<Self, String> {
        api::library().as_ref().map_err(Clone::clone)?;
        let (inputs, input) = Self::input_pair();
        Ok(Self {
            inputs,
            input,
            outputs: JackOutputs::new(),
            server: Mutex::new(None),
            kind,
            auto_connect,
            last_links: Arc::new(Mutex::new(None)),
        })
    }

    fn input_pair() -> (Arc<JackInputs>, Arc<JackInputBackend>) {
        let inputs = JackInputs::new();
        let input = Arc::new(JackInputBackend::new(inputs.clone()));
        (inputs, input)
    }

    /// Whether a server answers now.
    pub fn server_answers(&self) -> Result<(), String> {
        self.probe().map(|_| ())
    }

    /// Opens and closes a `Probe` client, returning its sample rate and a description of the
    /// server it reached.
    fn probe(&self) -> Result<(u32, String), String> {
        let client = Client::open(ClientKind::Probe)?;
        let description = match client.server_version() {
            Some(v) => format!("{}, JACK {v}", client.name()),
            None => client.name(),
        };
        *self.server.lock_ignore_poison() = Some(description.clone());
        Ok((client.sample_rate(), description))
    }
}

impl JackBackend {
    /// `open`, with the concrete stream (the live tests read its counters).
    fn open_jack(
        &mut self,
        callbacks: StreamCallbacks,
        buffer_frames: Option<u32>,
    ) -> Result<JackStream, String> {
        let client = Client::open(self.kind)?;
        if client.name_fallback {
            eprintln!(
                "JACK: the name Slimphonic is taken, running as {}",
                client.name()
            );
        }
        let rate = client.sample_rate();
        let format = StreamFormat {
            sample_rate: rate,
            out_channels: OUT_CHANNELS,
            rates: vec![rate],
            rate_fixed_by_server: true,
        };
        let StreamCallbacks {
            make_process,
            events,
            clock,
        } = callbacks;
        let process = make_process(&format);
        let ports = [
            client.register_port("out_1", api::PORT_IS_OUTPUT)?,
            client.register_port("out_2", api::PORT_IS_OUTPUT)?,
        ];
        let (tid_tx, tid_rx) = crate::rt_priority::tid_channel();
        let state = Box::new(ProcessState::new(
            Shared::new(clock, events, rate),
            process,
            tid_tx,
            client.api(),
            client.handle(),
            ports,
            DynamicPorts {
                inputs: self.inputs.clone(),
                outputs: self.outputs.clone(),
            },
        ));
        self.inputs.attach(client.api(), client.handle(), rate);
        self.outputs.attach(client.api(), client.handle());
        let hint = Arc::new(CallbackPriority::default());
        let worker_context = WorkerContext::new(
            next_generation(),
            WorkerContextKind::Realtime {
                priority: hint.clone(),
            },
        );
        // From here the stream owns the state, so an error below frees it in the right order.
        let mut stream = JackStream::new(
            format,
            worker_context,
            client,
            state,
            self.auto_connect,
            self.last_links.clone(),
        );
        callbacks::install(stream.client(), stream.state_ptr())?;
        // A rebuild (rate change, watchdog) keeps the quantum the user chose.
        if let Err(e) = stream.reapply_buffer(buffer_frames) {
            eprintln!("{e}");
        }
        crate::rt_priority::raise_audio_thread_priority_async(tid_rx, Some(hint));
        Ok(stream)
    }
}

impl AudioBackend for JackBackend {
    fn name(&self) -> &'static str {
        super::BackendId::Jack.name()
    }

    /// One "device": the server, at its fixed rate.
    fn devices(&self) -> Result<Vec<DeviceInfo>, String> {
        let (rate, description) = self.probe()?;
        Ok(vec![DeviceInfo {
            name: format!("JACK ({description})"),
            rates: vec![rate],
            preferred_rate: rate,
        }])
    }

    /// A `Some` buffer size is forced on the server; `None` leaves its quantum alone.
    fn open(
        &mut self,
        request: StreamRequest,
        callbacks: StreamCallbacks,
    ) -> Result<Box<dyn AudioStream>, String> {
        Ok(Box::new(self.open_jack(callbacks, request.buffer_frames)?))
    }

    /// Under JACK the inputs are JACK's capture ports.
    fn inputs(&self) -> Option<Arc<dyn AudioInputBackend>> {
        Some(self.input.clone())
    }

    /// The server's physical playback ports, by device.
    fn outputs(&self) -> Vec<OutputDevice> {
        self.outputs.devices()
    }

    /// The server's quantum rules.
    fn startup_buffer(&self) -> Option<u32> {
        None
    }

    fn report(&self) -> BackendReport {
        BackendReport {
            backend: self.name().to_string(),
            library_path: api::library().as_ref().ok().map(|a| a.library_path.clone()),
            server: self.server.lock_ignore_poison().clone(),
            ..Default::default()
        }
    }
}
