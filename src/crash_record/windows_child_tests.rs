//! `child_tests.rs`'s shape on Windows: this test binary re-run on `crash_child_entry`, which
//! installs the recorder as the GUI run does and then dies.

use super::*;
use crate::platform::signals::install_crash_recorder;
use crate::web_catalog::tools::{run_raw, Invocation};
use std::alloc::{GlobalAlloc, Layout, System};
use std::time::Duration;
use test_tmp::TestDir;
use windows_sys::Win32::Foundation::{EXCEPTION_ACCESS_VIOLATION, STATUS_HEAP_CORRUPTION};
use windows_sys::Win32::System::Diagnostics::Debug::{
    AddVectoredExceptionHandler, RaiseException, SetErrorMode, EXCEPTION_CONTINUE_EXECUTION,
    EXCEPTION_CONTINUE_SEARCH, EXCEPTION_POINTERS, SEM_NOGPFAULTERRORBOX,
};

const MODE: &str = "SLIMPHONIC_CRASH_CHILD";
const FILE: &str = "SLIMPHONIC_CRASH_FILE";

/// A plugin's own handler: it goes on from the fault raised below (no parameters), no other.
unsafe extern "system" fn handle_own(info: *mut EXCEPTION_POINTERS) -> i32 {
    let fault = &*(*info).ExceptionRecord;
    if fault.ExceptionCode == EXCEPTION_ACCESS_VIOLATION && fault.NumberParameters == 0 {
        return EXCEPTION_CONTINUE_EXECUTION;
    }
    EXCEPTION_CONTINUE_SEARCH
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
    if mode == "heap" {
        // The second free of one block is what the heap ends the process for.
        let layout = Layout::new::<[u64; 8]>();
        unsafe {
            let block = System.alloc(layout);
            System.dealloc(block, layout);
            System.dealloc(std::hint::black_box(block), layout);
        }
    }
    unsafe {
        AddVectoredExceptionHandler(0, Some(handle_own));
        RaiseException(EXCEPTION_ACCESS_VIOLATION as u32, 0, 0, std::ptr::null());
    }
    assert!(!Path::new(&file).exists(), "a handled fault is no crash");
    unsafe { std::ptr::read_volatile(std::hint::black_box(std::ptr::null::<u32>())) };
}

/// The record of a child in `mode`, which must have died of `code`, and its Status line.
fn crash_in(mode: &str, code: i32) -> (Record, String) {
    let dir = TestDir::new(&format!("windows_crash_{mode}"));
    let file = dir.join("child.crash");
    let exe = crate::platform::process::own_executable().expect("own executable");
    let entry = "crash_record::windows_child_tests::crash_child_entry";
    let args = ["--exact", entry, "--nocapture", "--test-threads=1"];
    let invocation = Invocation::for_program(exe.clone(), args)
        .env(MODE, mode)
        .env(FILE, file.as_os_str())
        .with_timeout(Duration::from_secs(60));
    let out = run_raw(invocation).expect("the child runs");
    assert_eq!(out.status.code(), Some(code), "{out:?}");
    let record = Record::parse(&std::fs::read(&file).expect("a record")).expect("it parses");
    assert_eq!(record.header.code, code);
    let line = record.attribute(&[], &exe).status_line();
    (record, line)
}

#[test]
fn a_handled_fault_leaves_no_record_and_the_null_read_that_then_kills_the_process_does() {
    let (record, line) = crash_in("null", EXCEPTION_ACCESS_VIOLATION);
    assert_eq!(record.header.fault_address, 0);
    let says = "Slimphonic crashed last time (access violation) in Slimphonic's own code (";
    assert!(line.starts_with(says), "{line}");
    assert!(line.contains(", thread "), "{line}");
}

#[test]
fn a_corrupted_heap_is_recorded_though_it_reaches_no_unhandled_filter() {
    let (_, line) = crash_in("heap", STATUS_HEAP_CORRUPTION);
    let says = "Slimphonic crashed last time (heap corruption) probably in Slimphonic's own code";
    assert!(line.starts_with(says), "{line}");
}
