//! The low-latency driver backend on Windows: a hardware maker's own driver (or a wrapper)
//! behind Steinberg's ASIO interface, bound by hand. One driver is one stream; it runs on a
//! thread of its own (`driver_thread.rs`) and calls the engine from its own real-time thread.
//! Playback only, on the driver's first two outputs.
//!
//! "ASIO" stays in the code: what the user reads is "Low-latency driver".

use std::ptr::null_mut;
use std::sync::Arc;

use windows_sys::core::w;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyW, RegGetValueW, RegOpenKeyExW, HKEY_LOCAL_MACHINE, KEY_READ,
    RRF_RT_REG_SZ,
};

use super::{AudioBackend, AudioStream, BackendId, DeviceInfo, StreamCallbacks, StreamRequest};
use crate::audio_input::AudioInputBackend;

mod api;
mod callbacks;
mod driver_thread;
mod stream;
#[cfg(test)]
mod tests;

use api::{DriverError, Instance};
use driver_thread::{Barred, Limits};
use stream::DriverStream;

/// One driver registered on this system; listing it loads nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstalledDriver {
    pub name: String,
    pub class_id: String,
}

/// The registered drivers, in the registry's order.
pub fn installed_drivers() -> Vec<InstalledDriver> {
    let mut drivers = Vec::new();
    let mut key = null_mut();
    // SAFETY: here and below: NUL-terminated names, and buffers passed with their sizes.
    let opened = unsafe {
        let path = w!("SOFTWARE\\ASIO");
        RegOpenKeyExW(HKEY_LOCAL_MACHINE, path, 0, KEY_READ, &mut key)
    };
    if opened != 0 {
        return drivers;
    }
    for index in 0.. {
        // A key's name has at most 255 characters.
        let mut name = [0u16; 256];
        if unsafe { RegEnumKeyW(key, index, name.as_mut_ptr(), name.len() as u32) } != 0 {
            break;
        }
        let mut class_id = [0u16; 64];
        let mut bytes = size_of_val(&class_id) as u32;
        let (value, to) = (w!("CLSID"), class_id.as_mut_ptr().cast());
        let read = unsafe {
            RegGetValueW(
                key,
                name.as_ptr(),
                value,
                RRF_RT_REG_SZ,
                null_mut(),
                to,
                &mut bytes,
            )
        };
        if read == 0 {
            let [name, class_id] = [&name[..], &class_id[..]].map(|t| {
                String::from_utf16_lossy(t)
                    .trim_end_matches('\0')
                    .to_string()
            });
            drivers.push(InstalledDriver { name, class_id });
        }
    }
    unsafe { RegCloseKey(key) };
    drivers
}

/// Makes the driver registered as a class id, on its thread.
type Create = Arc<dyn Fn(&str) -> Result<Instance, DriverError> + Send + Sync>;

/// The installed drivers as one backend, which opens the picked one.
pub struct DriverBackend {
    installed: Vec<InstalledDriver>,
    picked: Option<String>,
    /// The next open takes the driver's own rate, not the engine's last.
    own_rate: bool,
    /// The size the picked driver preferred when it was last opened.
    preferred: Option<u32>,
    /// The driver, rate and buffer size of every trial passed in this run.
    passed: Vec<(String, u32, Option<u32>)>,
    create: Create,
    limits: Limits,
    barred: Barred,
}

impl DriverBackend {
    pub fn installed(picked: Option<String>) -> Self {
        Self::new(
            installed_drivers(),
            Arc::new(driver_thread::create),
            Limits::default(),
            picked,
        )
    }

    fn new(
        installed: Vec<InstalledDriver>,
        create: Create,
        limits: Limits,
        picked: Option<String>,
    ) -> Self {
        Self {
            installed,
            picked,
            own_rate: true,
            preferred: None,
            passed: Vec::new(),
            create,
            limits,
            barred: Barred::default(),
        }
    }

    fn picked_entry(&self) -> Result<&InstalledDriver, String> {
        let name = self.picked.as_deref().unwrap_or_default();
        let found = self.installed.iter().find(|d| d.name == name);
        found.ok_or_else(|| DriverError::Own("not installed").text(name))
    }
}

impl AudioBackend for DriverBackend {
    fn name(&self) -> &'static str {
        BackendId::Driver.name()
    }

    /// Loads nothing: the rates are a guess until the driver is open, when the stream's format
    /// has them.
    fn devices(&self) -> Result<Vec<DeviceInfo>, String> {
        Ok(vec![DeviceInfo {
            name: self.picked_entry()?.name.clone(),
            rates: vec![48_000],
            preferred_rate: 48_000,
        }])
    }

    fn open(
        &mut self,
        mut request: StreamRequest,
        callbacks: StreamCallbacks,
    ) -> Result<Box<dyn AudioStream>, String> {
        let InstalledDriver { name, class_id } = self.picked_entry()?.clone();
        let preferred_before = self.preferred.filter(|_| self.own_rate);
        if self.own_rate {
            request.sample_rate = 0;
        }
        let create = self.create.clone();
        let mut stream = DriverStream::open(
            &name,
            move || create(&class_id),
            self.limits,
            self.barred.clone(),
            request,
            preferred_before,
            callbacks,
        )?;
        self.preferred = Some(stream.preferred);
        let size = stream.taken_buffer_frames(Some(0));
        let run = (name, stream.format().sample_rate, size);
        if !self.passed.contains(&run) {
            stream.trial(&run.0)?;
            self.passed.push(run);
        }
        self.own_rate = false;
        Ok(Box::new(stream))
    }

    fn inputs(&self) -> Option<Arc<dyn AudioInputBackend>> {
        None
    }

    fn startup_buffer(&self) -> Option<u32> {
        crate::settings::load_driver_buffer(self.picked.as_deref()?)
    }

    fn drivers(&self) -> Vec<String> {
        self.installed.iter().map(|d| d.name.clone()).collect()
    }

    fn picked_driver(&self) -> Option<String> {
        self.picked.clone()
    }

    fn pick_driver(&mut self, name: Option<String>) {
        self.picked = name;
        self.preferred = None;
        self.own_rate = true;
    }

    fn follow_driver(&mut self) {
        self.own_rate = true;
    }

    fn give_up_driver(&mut self, _why: &str) {
        self.passed.clear();
        self.own_rate = true;
    }
}
