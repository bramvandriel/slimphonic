//! The low-latency driver backend on Windows: a hardware maker's own driver (or a wrapper)
//! behind Steinberg's ASIO interface, bound by hand. One driver is one stream; it runs on a
//! thread of its own (`driver_thread.rs`) and calls the engine from its own real-time thread.
//! Playback only, on the driver's first two outputs.
//!
//! "ASIO" stays in the code: what the user reads is "Low-latency driver".

use std::ptr::{null, null_mut};

use windows_sys::core::w;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW, HKEY_LOCAL_MACHINE, KEY_READ,
    RRF_RT_REG_SZ,
};

use super::{StreamCallbacks, StreamRequest};

mod api;
mod callbacks;
mod driver_thread;
mod stream;
#[cfg(test)]
mod tests;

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
        let mut length = name.len() as u32;
        let (to, none) = (name.as_mut_ptr(), null_mut());
        let found = unsafe {
            RegEnumKeyExW(
                key,
                index,
                to,
                &mut length,
                null(),
                none,
                none.cast(),
                none.cast(),
            )
        };
        if found != 0 {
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
            // The size counts the closing NUL.
            let characters = (bytes as usize / 2).saturating_sub(1);
            drivers.push(InstalledDriver {
                name: String::from_utf16_lossy(&name[..length as usize]),
                class_id: String::from_utf16_lossy(&class_id[..characters]),
            });
        }
    }
    unsafe { RegCloseKey(key) };
    drivers
}

/// Opens drivers, and remembers for this run which ones stopped answering.
#[derive(Default)]
pub struct DriverBackend {
    barred: Barred,
}

impl DriverBackend {
    /// Opens `driver`, not started. Rate 0 and size `None` ask for the driver's own, and so
    /// does any value it does not take; the stream's format says what was granted.
    pub fn open(
        &self,
        driver: &InstalledDriver,
        request: StreamRequest,
        callbacks: StreamCallbacks,
    ) -> Result<DriverStream, String> {
        let class_id = driver.class_id.clone();
        DriverStream::open(
            &driver.name,
            move || driver_thread::create(&class_id),
            Limits::default(),
            self.barred.clone(),
            request,
            callbacks,
        )
    }

    /// Whether `name` stopped answering in this run; it is refused until the next one.
    pub fn is_barred(&self, name: &str) -> bool {
        self.barred.contains(name)
    }
}
