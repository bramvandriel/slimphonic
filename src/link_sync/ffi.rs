//! Hand-written declarations of `shim.cpp`'s C API; the structs mirror the C++ ones field for
//! field (change both together).

use super::{Request, Stamp};
use std::ffi::c_void;

extern "C" {
    pub fn slim_link_create(bpm: f64) -> *mut c_void;
    pub fn slim_link_destroy(link: *mut c_void);
    pub fn slim_link_enable(link: *mut c_void, on: i32) -> i32;
    pub fn slim_link_set_start_stop_sync(link: *mut c_void, on: i32) -> i32;
    #[cfg(test)]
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
