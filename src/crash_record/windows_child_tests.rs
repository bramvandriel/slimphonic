//! `child_tests.rs`'s shape on Windows: this test binary re-run on `crash_child_entry`, which
//! installs the recorder as the GUI run does and then dies, or handles its fault and ends well.

use super::*;
use crate::platform::signals::{install_crash_recorder, mark_run_ended};
use crate::web_catalog::tools::{run_raw, Invocation};
use std::process::ExitStatus;
use std::time::Duration;
use test_tmp::TestDir;
use windows_sys::Win32::Foundation::EXCEPTION_ACCESS_VIOLATION;
use windows_sys::Win32::System::Diagnostics::Debug::{
    AddVectoredExceptionHandler, RaiseException, SetErrorMode, EXCEPTION_CONTINUE_EXECUTION,
    EXCEPTION_POINTERS, SEM_NOGPFAULTERRORBOX,
};

const MODE: &str = "SLIMPHONIC_CRASH_CHILD";
const FILE: &str = "SLIMPHONIC_CRASH_FILE";

unsafe extern "system" fn handle_it(_: *mut EXCEPTION_POINTERS) -> i32 {
    EXCEPTION_CONTINUE_EXECUTION
}

/// The child half. With the variables unset (every normal run) it does nothing.
#[test]
fn crash_child_entry() {
    let (Ok(mode), Ok(file)) = (std::env::var(MODE), std::env::var(FILE)) else {
        return;
    };
    // No crash dialog on the desktop the tests run on.
    unsafe { SetErrorMode(SEM_NOGPFAULTERRORBOX) };
    install_crash_recorder(Path::new(&file));
    if mode == "null" {
        unsafe { std::ptr::read_volatile(std::hint::black_box(std::ptr::null::<u32>())) };
    }
    // A plugin's own handler, called after ours, lets the run go on.
    unsafe {
        AddVectoredExceptionHandler(0, Some(handle_it));
        RaiseException(EXCEPTION_ACCESS_VIOLATION as u32, 0, 0, std::ptr::null());
    }
    assert!(Path::new(&file).exists(), "the handled fault was recorded");
    mark_run_ended();
    std::process::exit(0);
}

/// How a child in `mode` ended and the record it left.
fn run_child(mode: &str) -> (ExitStatus, Option<Vec<u8>>) {
    let dir = TestDir::new(&format!("windows_crash_{mode}"));
    let file = dir.join("child.crash");
    let exe = crate::platform::process::own_executable().expect("own executable");
    let entry = "crash_record::windows_child_tests::crash_child_entry";
    let args = ["--exact", entry, "--nocapture", "--test-threads=1"];
    let invocation = Invocation::for_program(exe, args)
        .env(MODE, mode)
        .env(FILE, file.as_os_str())
        .with_timeout(Duration::from_secs(60));
    let out = run_raw(invocation).expect("the child runs");
    (out.status, std::fs::read(&file).ok())
}

#[test]
fn a_null_read_is_recorded_as_an_access_violation_in_our_own_code_and_still_kills_the_process() {
    let (status, record) = run_child("null");
    assert_eq!(status.code(), Some(EXCEPTION_ACCESS_VIOLATION));
    let record = Record::parse(&record.expect("a record")).expect("it parses");
    assert_eq!(record.header.code, EXCEPTION_ACCESS_VIOLATION);
    assert_eq!(record.header.fault_address, 0);
    assert!(!record.stack.is_empty());
    let own = crate::platform::process::own_executable().unwrap();
    let verdict = record.attribute(&[], &own);
    let line = verdict.status_line();
    let says = "Slimphonic crashed last time (access violation) in Slimphonic's own code (";
    assert!(line.starts_with(says), "{line}");
    assert!(!verdict.thread.is_empty(), "{line}");
}

#[test]
fn a_run_that_handled_its_fault_and_ended_well_leaves_no_record() {
    let (status, record) = run_child("handled");
    assert_eq!(status.code(), Some(0));
    assert!(record.is_none());
}
