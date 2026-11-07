//! The JACK backend (pipewire-jack today), loaded by hand from `libjack.so.0`. This unit
//! carries the library, the client and the server listing; the process callback and ports
//! arrive with J1b1, so `open` still refuses.

use std::sync::{Arc, Mutex};

use super::auto::BackendReport;
use super::{AudioBackend, AudioStream, DeviceInfo, StreamCallbacks, StreamRequest};
use crate::audio_input::AudioInputBackend;
use crate::lock::LockIgnorePoison;

mod api;
mod client;
#[cfg(test)]
mod tests;

use client::{Client, ClientKind};

pub struct JackBackend {
    input: Arc<dyn AudioInputBackend>,
    /// What the last successful open learned about the server, for the report.
    server: Mutex<Option<String>>,
}

impl JackBackend {
    /// Loads libjack and proves a client opens; the error is the start-up error the user sees.
    pub fn new() -> Result<Self, String> {
        let backend = Self {
            input: super::cpal::CpalBackend::input_backend(),
            server: Mutex::new(None),
        };
        backend.probe()?;
        Ok(backend)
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

impl AudioBackend for JackBackend {
    fn name(&self) -> &'static str {
        "jack"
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

    fn open(
        &mut self,
        _request: StreamRequest,
        _callbacks: StreamCallbacks,
    ) -> Result<Box<dyn AudioStream>, String> {
        drop(Client::open(ClientKind::for_process())?);
        Err("JACK: the process callback arrives with unit J1b1".to_string())
    }

    /// Recording stays on libpulse through J1.
    fn inputs(&self) -> Option<Arc<dyn AudioInputBackend>> {
        Some(self.input.clone())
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
