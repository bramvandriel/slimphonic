//! Ableton Link: the `LinkSession` seam (`seam.rs`), its real implementation over
//! `link_sync/shim.cpp` (Linux), the test fake and the off-Linux stub. The
//! audio half (`audio.rs`) is called by the callback; the session side is `app_link_sync.rs`.

mod audio;
#[cfg(test)]
mod audio_tests;
#[cfg(test)]
mod fake;
#[cfg(test)]
mod fake_tests;
#[cfg(target_os = "linux")]
mod ffi;
mod seam;
#[cfg(all(test, target_os = "linux"))]
mod tests;

pub use audio::{AppliedAlign, BlockPlay, LinkAudio, LinkReading};
#[cfg(test)]
pub use fake::FakeLink;
#[cfg(any(test, not(target_os = "linux")))]
use seam::UNAVAILABLE;
pub use seam::{LinkError, LinkSession, Request, Stamp};
pub use seam::{ALIGN_BEAT, SET_PLAYING, SET_TEMPO};

#[cfg(target_os = "linux")]
use std::ffi::c_void;
#[cfg(target_os = "linux")]
use std::ptr::NonNull;

/// One `ableton::Link` (its constructor starts its threads, its destructor joins them).
#[cfg(target_os = "linux")]
pub struct Link(NonNull<c_void>);

// SAFETY: the object may move between threads; the shim's calls are serialised by `&mut self`
// (ticks) and Link's own thread-safety (the rest).
#[cfg(target_os = "linux")]
unsafe impl Send for Link {}

#[cfg(target_os = "linux")]
fn code(result: i32) -> Result<(), LinkError> {
    if result == 0 {
        Ok(())
    } else {
        Err(LinkError("Ableton Link reported an error"))
    }
}

#[cfg(target_os = "linux")]
impl Link {
    pub fn new(bpm: f64) -> Result<Self, LinkError> {
        // SAFETY: plain value argument; null on failure.
        NonNull::new(unsafe { ffi::slim_link_create(bpm) })
            .map(Self)
            .ok_or(LinkError("Ableton Link could not create a session"))
    }
}

#[cfg(target_os = "linux")]
impl LinkSession for Link {
    fn enable(&self, on: bool) -> Result<(), LinkError> {
        // SAFETY: the pointer is live for as long as `self`.
        code(unsafe { ffi::slim_link_enable(self.0.as_ptr(), on.into()) })
    }

    fn set_start_stop_sync(&self, on: bool) -> Result<(), LinkError> {
        // SAFETY: as `enable`.
        code(unsafe { ffi::slim_link_set_start_stop_sync(self.0.as_ptr(), on.into()) })
    }

    #[cfg(test)]
    fn num_peers(&self) -> usize {
        // SAFETY: as `enable`.
        unsafe { ffi::slim_link_num_peers(self.0.as_ptr()) }.max(0) as usize
    }

    fn audio_tick(&mut self, request: &Request) -> Result<Stamp, LinkError> {
        let mut stamp = Stamp::default();
        // SAFETY: live pointer; both structs are valid for the call.
        code(unsafe { ffi::slim_link_audio_tick(self.0.as_ptr(), request, &mut stamp) })?;
        Ok(stamp)
    }

    fn app_tick(&mut self, request: &Request) -> Result<Stamp, LinkError> {
        let mut stamp = Stamp::default();
        // SAFETY: as `audio_tick`.
        code(unsafe { ffi::slim_link_app_tick(self.0.as_ptr(), request, &mut stamp) })?;
        Ok(stamp)
    }
}

#[cfg(target_os = "linux")]
impl Drop for Link {
    fn drop(&mut self) {
        // SAFETY: the one owner; joins Link's threads.
        unsafe { ffi::slim_link_destroy(self.0.as_ptr()) }
    }
}

/// Off Linux there is no shim: a session cannot be created and nothing else is reachable.
#[cfg(not(target_os = "linux"))]
pub struct Link(());

#[cfg(not(target_os = "linux"))]
impl Link {
    pub fn new(_bpm: f64) -> Result<Self, LinkError> {
        Err(LinkError(UNAVAILABLE))
    }
}

#[cfg(not(target_os = "linux"))]
impl LinkSession for Link {
    fn enable(&self, _on: bool) -> Result<(), LinkError> {
        unreachable!("no Link session exists off Linux")
    }
    fn set_start_stop_sync(&self, _on: bool) -> Result<(), LinkError> {
        unreachable!("no Link session exists off Linux")
    }
    #[cfg(test)]
    fn num_peers(&self) -> usize {
        unreachable!("no Link session exists off Linux")
    }
    fn audio_tick(&mut self, _request: &Request) -> Result<Stamp, LinkError> {
        unreachable!("no Link session exists off Linux")
    }
    fn app_tick(&mut self, _request: &Request) -> Result<Stamp, LinkError> {
        unreachable!("no Link session exists off Linux")
    }
}
