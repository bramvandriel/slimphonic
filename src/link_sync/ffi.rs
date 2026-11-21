//! Hand-written declarations of `shim.cpp`'s C API; the structs mirror the C++ ones field for
//! field (change both together).

use std::ffi::c_void;

pub const SET_TEMPO: u32 = 1;
pub const ALIGN_BEAT: u32 = 2;
pub const SET_PLAYING: u32 = 4;

/// What one tick asks of the session; `flags` says which fields count.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Request {
    pub flags: u32,
    pub playing: u32,
    pub quantum: f64,
    pub tempo_bpm: f64,
    pub beat: f64,
    /// Added to Link's clock: the instant the tick evaluates and applies everything at.
    pub latency_us: i64,
}

/// What one tick read, after applying the request.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Stamp {
    pub link_now_us: i64,
    pub at_us: i64,
    pub tempo_bpm: f64,
    pub beat: f64,
    pub phase: f64,
    pub play_time_us: i64,
    pub playing: u32,
    pub pad: u32,
    pub num_peers: u64,
}

extern "C" {
    pub fn slim_link_create(bpm: f64) -> *mut c_void;
    pub fn slim_link_destroy(link: *mut c_void);
    pub fn slim_link_enable(link: *mut c_void, on: i32) -> i32;
    pub fn slim_link_set_start_stop_sync(link: *mut c_void, on: i32) -> i32;
    pub fn slim_link_num_peers(link: *mut c_void) -> i64;
    pub fn slim_link_audio_tick(
        link: *mut c_void,
        request: *const Request,
        stamp: *mut Stamp,
    ) -> i32;
    pub fn slim_link_app_tick(link: *mut c_void, request: *const Request, stamp: *mut Stamp)
        -> i32;
    #[cfg(test)]
    pub fn slim_link_test_throw() -> i32;
}
