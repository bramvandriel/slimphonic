//! Ableton Link, the safe face over `link_sync/shim.cpp`: one owned session object. Nothing
//! calls it yet; the seam, the audio half and the session follow in later units.

mod ffi;

#[cfg(test)]
mod tests;

use std::ffi::c_void;
use std::ptr::NonNull;

pub use ffi::{Request, Stamp};
#[cfg(test)]
pub use ffi::{ALIGN_BEAT, SET_PLAYING, SET_TEMPO};

/// A Link error: the shim caught a C++ exception or could not create the session.
#[derive(Debug, PartialEq, Eq)]
pub struct LinkError;

/// One `ableton::Link` (its constructor starts its threads, its destructor joins them).
/// The tick calls are not thread-safe against each other, so they take `&mut self`.
pub struct Link(NonNull<c_void>);

// SAFETY: the object may move between threads; the shim's calls are serialised by `&mut self`
// (ticks) and Link's own thread-safety (the rest).
unsafe impl Send for Link {}

fn code(result: i32) -> Result<(), LinkError> {
    if result == 0 {
        Ok(())
    } else {
        Err(LinkError)
    }
}

impl Link {
    pub fn new(bpm: f64) -> Result<Self, LinkError> {
        // SAFETY: plain value argument; null on failure.
        NonNull::new(unsafe { ffi::slim_link_create(bpm) })
            .map(Self)
            .ok_or(LinkError)
    }

    pub fn enable(&self, on: bool) -> Result<(), LinkError> {
        // SAFETY: the pointer is live for as long as `self`.
        code(unsafe { ffi::slim_link_enable(self.0.as_ptr(), on.into()) })
    }

    pub fn set_start_stop_sync(&self, on: bool) -> Result<(), LinkError> {
        // SAFETY: as `enable`.
        code(unsafe { ffi::slim_link_set_start_stop_sync(self.0.as_ptr(), on.into()) })
    }

    pub fn num_peers(&self) -> usize {
        // SAFETY: as `enable`.
        unsafe { ffi::slim_link_num_peers(self.0.as_ptr()) }.max(0) as usize
    }

    /// The audio thread's one call per callback (its rules: only this call, never beside another tick).
    pub fn audio_tick(&mut self, request: &Request) -> Result<Stamp, LinkError> {
        let mut stamp = Stamp::default();
        // SAFETY: live pointer; both structs are valid for the call.
        code(unsafe { ffi::slim_link_audio_tick(self.0.as_ptr(), request, &mut stamp) })?;
        Ok(stamp)
    }

    /// The GUI thread's version, only while no audio callback runs.
    pub fn app_tick(&mut self, request: &Request) -> Result<Stamp, LinkError> {
        let mut stamp = Stamp::default();
        // SAFETY: as `audio_tick`.
        code(unsafe { ffi::slim_link_app_tick(self.0.as_ptr(), request, &mut stamp) })?;
        Ok(stamp)
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        // SAFETY: the one owner; joins Link's threads.
        unsafe { ffi::slim_link_destroy(self.0.as_ptr()) }
    }
}
