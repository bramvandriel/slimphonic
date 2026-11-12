//! The recorder in real crashing processes: this test binary re-run on `crash_child_entry`
//! (the shape of `web_catalog/probe_tests.rs`), which installs the recorder and then dies.

use super::tests::{record_bytes, Scratch};
use super::*;
use crate::platform::signals::install_crash_recorder;
use crate::web_catalog::tools::{run_raw, Invocation};
use std::time::Duration;

const MODE: &str = "SLIMPHONIC_CRASH_CHILD";
const FILE: &str = "SLIMPHONIC_CRASH_FILE";

/// The child half. With the variables unset (every normal run) it does nothing.
#[test]
fn crash_child_entry() {
    let (Ok(mode), Ok(file)) = (std::env::var(MODE), std::env::var(FILE)) else {
        return;
    };
    install_crash_recorder(Path::new(&file));
    match mode.as_str() {
        "null" => unsafe {
            std::ptr::write_volatile(std::hint::black_box(std::ptr::null_mut::<u32>()), 1)
        },
        "abort" => unsafe { libc::abort() },
        "sigkill" => unsafe {
            libc::kill(libc::getpid(), libc::SIGKILL);
        },
        "plugin" => {
            // The Gate's `get_factory` reads the id string it is given: an address that is
            // mapped nowhere makes the read fault inside the plugin's own library.
            use clap_abi::ClapPluginEntry;
            let gate = crate::plugin_library::bundled_clap("slimphonic_gate", "gate.clap");
            let lib = crate::plugin_library::open_library_eager(&gate).expect("the Gate opens");
            let entry = unsafe {
                *lib.get::<*const ClapPluginEntry>(b"clap_entry\0")
                    .expect("entry")
            };
            unsafe { ((*entry).get_factory)(8 as *const std::ffi::c_char) };
        }
        other => panic!("unknown crash mode {other}"),
    }
    std::process::exit(0);
}

/// Runs the child in `mode`; returns the signal that ended it and the record it left.
fn crash_in(mode: &str) -> (Option<i32>, Option<Vec<u8>>, Scratch) {
    let dir = Scratch::new(mode);
    let file = dir.0.join("child.crash");
    let exe = crate::platform::process::own_executable().expect("own executable");
    let args = [
        "--exact",
        "crash_record::child_tests::crash_child_entry",
        "--nocapture",
        "--test-threads=1",
    ];
    let invocation = Invocation::for_program(exe, args)
        .env(MODE, mode)
        .env(FILE, file.as_os_str())
        .with_timeout(Duration::from_secs(60));
    let out = run_raw(invocation).expect("the child runs");
    let record = std::fs::read(&file).ok();
    (
        crate::platform::process::exit_signal(&out.status),
        record,
        dir,
    )
}

fn own() -> PathBuf {
    crate::platform::process::own_executable().unwrap()
}

fn verdict_of(bytes: &[u8], known: &[KnownPlugin]) -> Verdict {
    Record::parse(bytes)
        .expect("the record parses")
        .attribute(known, &own())
}

#[test]
fn a_null_write_in_our_code_is_recorded_as_slimphonics_own_and_still_kills_the_process() {
    let (signal, record, _dir) = crash_in("null");
    assert_eq!(signal, Some(libc::SIGSEGV));
    let verdict = verdict_of(&record.expect("a record"), &[]);
    println!("{}\n{}", verdict.status_line(), verdict.block());
    assert_eq!(verdict.signal, libc::SIGSEGV);
    assert_eq!(verdict.fault_address, 0);
    assert!(verdict.code > 0);
    assert!(!verdict.probably);
    assert_eq!(
        verdict.culprit.as_ref().map(|c| c.label.as_str()),
        Some("Slimphonic's own code")
    );
}

#[test]
fn abort_is_recorded_as_sigabrt_and_attributed_to_our_code_through_the_stack() {
    let (signal, record, _dir) = crash_in("abort");
    assert_eq!(signal, Some(libc::SIGABRT));
    let verdict = verdict_of(&record.expect("a record"), &[]);
    println!("{}\n{}", verdict.status_line(), verdict.block());
    assert_eq!(verdict.signal, libc::SIGABRT);
    assert!(verdict.code <= 0);
    assert!(verdict
        .status_line()
        .contains("(SIGABRT) probably in Slimphonic's own code"));
}

#[test]
fn a_fault_inside_a_loaded_bundled_plugin_is_attributed_to_it() {
    let gate = crate::plugin_library::bundled_clap("slimphonic_gate", "gate.clap");
    let (signal, record, _dir) = crash_in("plugin");
    assert_eq!(signal, Some(libc::SIGSEGV));
    let known = [KnownPlugin {
        name: "Slim Gate".into(),
        path: gate,
        bundled: true,
    }];
    let verdict = verdict_of(&record.expect("a record"), &known);
    println!("{}\n{}", verdict.status_line(), verdict.block());
    assert_eq!(
        verdict.culprit.as_ref().map(|c| c.label.as_str()),
        Some("Slim Gate (built in)")
    );
}

#[test]
fn a_process_killed_with_sigkill_leaves_no_record() {
    let (signal, record, _dir) = crash_in("sigkill");
    assert_eq!(signal, Some(libc::SIGKILL));
    assert!(record.is_none());
}

#[test]
fn the_handler_path_allocates_and_frees_nothing() {
    let dir = Scratch::new("alloc");
    let file = dir.0.join("alloc.crash");
    crate::platform::signals::store_test_record_path(&file);
    // The first call may touch lazily initialised thread state; the measured one is the second.
    crate::platform::signals::recorder::write_test_record();
    let before = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    crate::platform::signals::recorder::write_test_record();
    let after = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    assert_eq!(before, after);
    let bytes = std::fs::read(&file).unwrap();
    let record = Record::parse(&bytes).expect("the stand-in record parses");
    assert!(!record.maps.is_empty(), "the maps text was copied");
    assert!(record.stack.is_empty(), "a null context records no stack");
    let _ = record_bytes; // the synthetic builder lives in tests.rs
}
