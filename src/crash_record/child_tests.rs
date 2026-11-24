//! The recorder in real crashing processes: this test binary re-run on `crash_child_entry`
//! (the shape of `web_catalog/probe_tests.rs`), which installs the recorder and the exit hook,
//! as the GUI run does, and then dies or exits.

use super::tests::{record_bytes, Scratch};
use super::*;
use crate::platform::signals::{
    install_crash_recorder, install_exit_recorder, EXIT_BEHIND_OUR_BACK,
};
use crate::web_catalog::tools::{run_raw, Invocation};
use std::process::ExitStatus;
use std::time::Duration;

const MODE: &str = "SLIMPHONIC_CRASH_CHILD";
const FILE: &str = "SLIMPHONIC_CRASH_FILE";
/// The "plugin" mode's library, when not the bundled Gate.
const LIBRARY: &str = "SLIMPHONIC_CRASH_LIBRARY";
/// The session marker the exit hook removes in the closing state.
const MARKER: &str = "SLIMPHONIC_CRASH_MARKER";

/// Tests in this process that point the recorder's one path buffer at their own file.
static RECORD_PATH: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The child half. With the variables unset (every normal run) it does nothing.
#[test]
fn crash_child_entry() {
    let (Ok(mode), Ok(file)) = (std::env::var(MODE), std::env::var(FILE)) else {
        return;
    };
    crate::platform::process::no_core_dumps();
    install_crash_recorder(Path::new(&file));
    let marker = std::env::var_os(MARKER).map(PathBuf::from);
    install_exit_recorder(marker.as_deref());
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
            let gate = std::env::var_os(LIBRARY).map_or_else(
                || crate::plugin_library::bundled_clap("slimphonic_gate", "gate.clap"),
                PathBuf::from,
            );
            let lib = crate::plugin_library::open_library_eager(&gate).expect("the Gate opens");
            let entry = unsafe {
                *lib.get::<*const ClapPluginEntry>(b"clap_entry\0")
                    .expect("entry")
            };
            unsafe { ((*entry).get_factory)(8 as *const std::ffi::c_char) };
        }
        // A plugin's `exit` while the app runs.
        "exit0" => unsafe { libc::exit(0) },
        "exit3" => unsafe { libc::exit(3) },
        // `exit` on a second thread while this one holds a lock and waits: the hook must take
        // no lock of its own. A hang ends in the test's timeout, a missed hook in code 5.
        "exit_locked" => {
            let lock = std::sync::Mutex::new(());
            let _held = lock.lock().unwrap();
            let _out = std::io::stdout().lock();
            std::thread::spawn(|| unsafe { libc::exit(0) });
            std::thread::sleep(Duration::from_secs(20));
            unsafe { libc::_exit(5) };
        }
        // A plugin's `exit` during the app's own shutdown.
        "closing" => {
            crate::platform::signals::mark_run_closing();
            unsafe { libc::exit(0) };
        }
        // The app's own end: `main` returned.
        "ended" => crate::platform::signals::mark_run_ended(),
        // Whether this child could leave a core, reported as its exit code.
        "dumpable" => {
            crate::platform::signals::mark_run_ended();
            std::process::exit(crate::platform::process::is_dumpable() as i32)
        }
        other => panic!("unknown crash mode {other}"),
    }
    std::process::exit(0);
}

/// How a child in `mode` ended and the record it left; `marker` is handed to its exit hook.
fn run_child(mode: &str, marker: Option<&Path>) -> (ExitStatus, Option<Vec<u8>>, Scratch) {
    let dir = Scratch::new(&format!("exit_{mode}"));
    let file = dir.0.join("child.crash");
    let mut invocation = child_invocation(mode, &file);
    if let Some(marker) = marker {
        invocation = invocation.env(MARKER, marker.as_os_str());
    }
    let out = run_raw(invocation).expect("the child runs");
    (out.status, std::fs::read(&file).ok(), dir)
}

/// The child's run: this test binary on `crash_child_entry`, its temp root inside ours.
fn child_invocation(mode: &str, file: &Path) -> Invocation {
    let exe = crate::platform::process::own_executable().expect("own executable");
    let args = [
        "--exact",
        "crash_record::child_tests::crash_child_entry",
        "--nocapture",
        "--test-threads=1",
    ];
    Invocation::for_program(exe, args)
        .env(MODE, mode)
        .env(FILE, file.as_os_str())
        .env("TMPDIR", std::env::temp_dir())
        .with_timeout(Duration::from_secs(60))
}

/// Runs the child in `mode`; returns the signal that ended it and the record it left.
fn crash_in(mode: &str) -> (Option<i32>, Option<Vec<u8>>, Scratch) {
    crash_with(mode, None)
}

/// `crash_in`, the "plugin" mode faulting in `library` when given.
fn crash_with(mode: &str, library: Option<&Path>) -> (Option<i32>, Option<Vec<u8>>, Scratch) {
    let dir = Scratch::new(&format!(
        "{mode}{}",
        if library.is_some() { "_lib" } else { "" }
    ));
    let file = dir.0.join("child.crash");
    let mut invocation = child_invocation(mode, &file);
    if let Some(library) = library {
        invocation = invocation.env(LIBRARY, library.as_os_str());
    }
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
        key: None,
    }];
    let verdict = verdict_of(&record.expect("a record"), &known);
    println!("{}\n{}", verdict.status_line(), verdict.block());
    assert_eq!(
        verdict.culprit.as_ref().map(|c| c.label.as_str()),
        Some("Slim Gate (built in)")
    );
}

/// End to end: a real fault inside a third-party copy of the Gate, then the next start's
/// reading of that record turns the copy's key on.
#[test]
fn a_real_crash_in_a_third_party_plugin_turns_its_crash_protection_on_at_the_next_start() {
    let library_dir = Scratch::new("third_party_gate");
    let copy = library_dir.0.join("gate_copy.clap");
    std::fs::copy(
        crate::plugin_library::bundled_clap("slimphonic_gate", "gate.clap"),
        &copy,
    )
    .unwrap();
    let (signal, record, records) = crash_with("plugin", Some(&copy));
    assert_eq!(signal, Some(libc::SIGSEGV));
    assert!(record.is_some(), "a record");
    let scanned: Vec<AnyPluginInfo> = crate::clap_host::plugins_in_file(&copy)
        .expect("the copy scans")
        .into_iter()
        .map(|info| AnyPluginInfo::from_arc(std::sync::Arc::new(info)))
        .collect();
    let known = known_plugins(&scanned);
    assert!(!known[0].bundled);
    let key = known[0].key.clone().expect("a CLAP key");
    crate::settings::with_temp_config_home(|| {
        let mut prefs = super::tests::prefs();
        let lines = report_directory(&records.0, &known, &own(), &mut prefs);
        println!("{lines:?}");
        assert!(prefs.sandboxed(&key));
        assert!(
            lines[0].contains("now runs with Crash protection (sandbox)"),
            "{lines:?}"
        );
    });
}

#[test]
fn a_process_killed_with_sigkill_leaves_no_record() {
    let (signal, record, _dir) = crash_in("sigkill");
    assert_eq!(signal, Some(libc::SIGKILL));
    assert!(record.is_none());
}

#[test]
fn the_handler_path_allocates_and_frees_nothing() {
    let _path = RECORD_PATH.lock().unwrap();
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

#[test]
fn a_child_that_calls_exit_0_mid_run_leaves_an_exit_record_and_ends_with_the_behind_our_back_code()
{
    let (status, record, _dir) = run_child("exit0", None);
    assert_eq!(status.code(), Some(EXIT_BEHIND_OUR_BACK));
    let verdict = verdict_of(&record.expect("a record"), &[]);
    println!("{}\n{}", verdict.status_line(), verdict.block());
    assert_eq!(verdict.signal, EXIT_RECORD_SIGNAL);
    assert_eq!(verdict.code, 0);
    assert_eq!(verdict.instruction, 0);
    // The test's own code called `exit`: past libc's exit path the caller is our executable.
    assert!(
        verdict.status_line().starts_with(
            "Slimphonic was closed last time by an exit call in Slimphonic's own code"
        ),
        "{}",
        verdict.block()
    );
}

#[test]
fn a_child_that_calls_exit_3_records_the_status() {
    let (status, record, _dir) = run_child("exit3", None);
    assert_eq!(status.code(), Some(EXIT_BEHIND_OUR_BACK));
    let verdict = verdict_of(&record.expect("a record"), &[]);
    assert_eq!(verdict.signal, EXIT_RECORD_SIGNAL);
    assert_eq!(verdict.code, 3);
    assert!(verdict.block().contains("exit status 3"));
}

#[test]
fn a_child_that_calls_exit_from_a_second_thread_while_the_main_thread_holds_a_lock_still_records_and_ends(
) {
    let started = std::time::Instant::now();
    let (status, record, _dir) = run_child("exit_locked", None);
    assert_eq!(status.code(), Some(EXIT_BEHIND_OUR_BACK));
    assert!(
        started.elapsed() < Duration::from_secs(15),
        "the hook waited"
    );
    let verdict = verdict_of(&record.expect("a record"), &[]);
    assert_eq!(verdict.signal, EXIT_RECORD_SIGNAL);
}

#[test]
fn a_child_in_the_closing_state_leaves_a_record_removes_its_marker_and_ends_with_code_0() {
    let markers = Scratch::new("closing_marker");
    let marker = markers.0.join("4242.json");
    std::fs::write(&marker, "{}").unwrap();
    let (status, record, _dir) = run_child("closing", Some(&marker));
    assert_eq!(status.code(), Some(0));
    assert!(!marker.exists(), "the marker was removed");
    let verdict = verdict_of(&record.expect("a record"), &[]);
    assert_eq!(verdict.signal, EXIT_RECORD_SIGNAL);
}

#[test]
fn a_child_that_ends_normally_leaves_no_record() {
    let markers = Scratch::new("ended_marker");
    let marker = markers.0.join("4243.json");
    std::fs::write(&marker, "{}").unwrap();
    let (status, record, _dir) = run_child("ended", Some(&marker));
    assert_eq!(status.code(), Some(0));
    assert!(record.is_none());
    assert!(marker.exists(), "the hook leaves the app's own end alone");
}

#[test]
fn a_child_that_crashes_with_a_signal_still_leaves_a_crash_record_not_an_exit_record() {
    let (status, record, _dir) = run_child("null", None);
    assert_eq!(
        crate::platform::process::exit_signal(&status),
        Some(libc::SIGSEGV)
    );
    let verdict = verdict_of(&record.expect("a record"), &[]);
    assert_eq!(verdict.signal, libc::SIGSEGV);
    assert!(verdict
        .status_line()
        .starts_with("Slimphonic crashed last time (SIGSEGV)"));
}

#[test]
fn the_exit_hook_allocates_and_frees_nothing() {
    let _path = RECORD_PATH.lock().unwrap();
    let dir = Scratch::new("exit_alloc");
    let file = dir.0.join("exit_alloc.crash");
    crate::platform::signals::store_test_record_path(&file);
    crate::platform::signals::recorder::write_test_exit_record(3);
    let before = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    crate::platform::signals::recorder::write_test_exit_record(3);
    let after = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    assert_eq!(before, after);
    let record = Record::parse(&std::fs::read(&file).unwrap()).expect("the record parses");
    assert_eq!(record.header.signal, EXIT_RECORD_SIGNAL);
    assert_eq!(record.header.code, 3);
    assert!(
        !record.stack.is_empty(),
        "the stack from the hook up was copied"
    );
    assert!(!record.maps.is_empty(), "the maps text was copied");
}

/// Every test child that is crashed on purpose is not dumpable (systemd-coredump
/// wrote a 0.9 MB dump per crash, 4 GB in all): this file's own children are measured, the
/// other kinds' entries must call the same function.
#[test]
fn a_child_crashed_on_purpose_leaves_no_core_dump() {
    let dir = Scratch::new("dumpable");
    let out = run_raw(child_invocation("dumpable", &dir.0.join("child.crash"))).unwrap();
    assert_eq!(out.status.code(), Some(0), "the child is not dumpable");
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for (file, entry) in [
        ("plugin_sandbox/tests.rs", "fn host_child_entry"),
        ("web_catalog/probe_tests.rs", "fn probe_child_entry"),
        ("app_supervisor_tests.rs", "fn child_rig"),
    ] {
        let text = std::fs::read_to_string(src.join(file)).unwrap();
        let body = &text[text.find(entry).unwrap()..];
        let body = &body[..body.find("\n}\n").unwrap()];
        assert!(body.contains("no_core_dumps()"), "{file}: {entry}");
    }
}
