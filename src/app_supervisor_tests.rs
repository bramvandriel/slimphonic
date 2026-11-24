//! The supervisor against fake children: this test binary re-run on an ignored role test, so
//! no real app starts. A child finds its scratch folder from its parent's pid and its role.

#![cfg(target_os = "linux")]

use std::ffi::OsString;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::app_supervisor::{forward_terminate, run, supervision_wanted};
use crate::web_catalog::tools::spawn_inheriting;

/// A scratch folder removed on drop, named by the supervisor's pid and the role.
struct Rig {
    dir: PathBuf,
}

impl Rig {
    fn new(supervisor_pid: u32, role: &str) -> Rig {
        let dir =
            std::env::temp_dir().join(format!("slimphonic_supervisor_{supervisor_pid}_{role}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Rig { dir }
    }

    fn marker(&self, pid: u32) -> PathBuf {
        self.dir.join(format!("{pid}.json"))
    }

    fn runs(&self) -> usize {
        std::fs::read_to_string(self.dir.join("runs"))
            .map(|text| text.lines().count())
            .unwrap_or(0)
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn spawn_role(role: &str) -> std::io::Result<std::process::Child> {
    let args: Vec<OsString> = [
        "--exact",
        &format!("app_supervisor_tests::{role}"),
        "--ignored",
        "--nocapture",
        "--test-threads=1",
    ]
    .iter()
    .map(OsString::from)
    .collect();
    spawn_inheriting(&std::env::current_exe().unwrap(), &args)
}

/// The scratch folder of the child test running as `role`, under the supervisor that spawned
/// it. The supervisor's rig owns the folder, so this handle never deletes it.
fn child_rig(role: &str) -> std::mem::ManuallyDrop<Rig> {
    // Several of these children abort on purpose.
    crate::platform::process::no_core_dumps();
    let parent = std::os::unix::process::parent_id();
    // Every test process has a temp root of its own (`platform/test_tmp.rs`), made inside its
    // parent's: the parent's is this root's parent.
    let parent_root = std::env::temp_dir().parent().unwrap().to_path_buf();
    let dir = parent_root.join(format!("slimphonic_supervisor_{parent}_{role}"));
    std::fs::create_dir_all(&dir).unwrap();
    std::mem::ManuallyDrop::new(Rig { dir })
}

fn note_run(rig: &Rig) {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(rig.dir.join("runs"))
        .unwrap();
    writeln!(file, "run").unwrap();
}

fn supervise_role(role: &str, rig: &Rig) -> i32 {
    run(
        || spawn_role(role),
        |pid| rig.marker(pid).exists(),
        Duration::ZERO,
    )
}

#[test]
#[ignore = "run as a child process by the supervisor tests"]
fn child_crash_once() {
    let rig = child_rig("child_crash_once");
    note_run(&rig);
    if rig.runs() == 1 {
        std::fs::write(rig.marker(std::process::id()), "{}").unwrap();
        std::process::abort();
    }
    std::process::exit(0);
}

#[test]
#[ignore = "run as a child process by the supervisor tests"]
fn child_crash_always() {
    let rig = child_rig("child_crash_always");
    note_run(&rig);
    std::fs::write(rig.marker(std::process::id()), "{}").unwrap();
    std::process::abort();
}

#[test]
#[ignore = "run as a child process by the supervisor tests"]
fn child_crash_without_marker() {
    let rig = child_rig("child_crash_without_marker");
    note_run(&rig);
    std::process::abort();
}

#[test]
#[ignore = "run as a child process by the supervisor tests"]
fn child_clean_exit() {
    let rig = child_rig("child_clean_exit");
    note_run(&rig);
    std::process::exit(0);
}

/// Exit code 0 with the marker left, as a plugin's `exit` or `_exit` leaves it, then a clean
/// quit.
#[test]
#[ignore = "run as a child process by the supervisor tests"]
fn child_exit_zero_once() {
    let rig = child_rig("child_exit_zero_once");
    note_run(&rig);
    if rig.runs() == 1 {
        std::fs::write(rig.marker(std::process::id()), "{}").unwrap();
    }
    std::process::exit(0);
}

#[test]
#[ignore = "run as a child process by the supervisor tests"]
fn child_exit_zero_always() {
    let rig = child_rig("child_exit_zero_always");
    note_run(&rig);
    std::fs::write(rig.marker(std::process::id()), "{}").unwrap();
    std::process::exit(0);
}

#[test]
#[ignore = "run as a child process by the supervisor tests"]
fn child_behind_our_back_once() {
    let rig = child_rig("child_behind_our_back_once");
    note_run(&rig);
    if rig.runs() == 1 {
        std::fs::write(rig.marker(std::process::id()), "{}").unwrap();
        std::process::exit(crate::platform::signals::EXIT_BEHIND_OUR_BACK);
    }
    std::process::exit(0);
}

#[test]
#[ignore = "run as a child process by the supervisor tests"]
fn child_exit_without_a_frame() {
    let rig = child_rig("child_exit_without_a_frame");
    note_run(&rig);
    std::fs::write(rig.marker(std::process::id()), "{}").unwrap();
    std::process::exit(crate::app_session_marker::EXIT_WITHOUT_A_FRAME);
}

#[test]
#[ignore = "run as a child process by the supervisor tests"]
fn child_sigterm_death() {
    let rig = child_rig("child_sigterm_death");
    note_run(&rig);
    std::fs::write(rig.marker(std::process::id()), "{}").unwrap();
    crate::platform::process::terminate(std::process::id());
    std::thread::sleep(Duration::from_secs(10));
    std::process::exit(0);
}

#[test]
#[ignore = "run as a child process by the supervisor tests"]
fn child_waits_for_terminate() {
    let rig = child_rig("child_waits_for_terminate");
    crate::platform::signals::on_terminate(|| std::process::exit(0));
    std::fs::write(rig.dir.join("ready"), "").unwrap();
    std::thread::sleep(Duration::from_secs(20));
    std::process::exit(3);
}

/// The supervisor role of the forwarding test: a real process, because `on_terminate` installs
/// once per process and must be this process's forwarder.
#[test]
#[ignore = "run as a child process by the_parent_forwards_sigterm_to_the_child"]
fn supervisor_waiting_for_a_terminate() {
    let rig = Rig::new(std::process::id(), "child_waits_for_terminate");
    crate::platform::signals::on_terminate(forward_terminate);
    let code = supervise_role("child_waits_for_terminate", &rig);
    drop(rig);
    std::process::exit(code);
}

/// A real supervisor process over `child_exit_zero_once`, so its restart line can be read from
/// its stderr; it prints how many runs there were.
#[test]
#[ignore = "run as a child process by exit_code_0_with_a_marker_is_respawned_once_and_the_line_is_printed"]
fn supervisor_of_an_exit_zero_with_a_marker() {
    let rig = Rig::new(std::process::id(), "child_exit_zero_once");
    let code = supervise_role("child_exit_zero_once", &rig);
    eprintln!("[runs] {}", rig.runs());
    drop(rig);
    std::process::exit(code);
}

#[test]
fn a_child_that_crashes_with_a_marker_is_respawned_once() {
    let rig = Rig::new(std::process::id(), "child_crash_once");
    assert_eq!(supervise_role("child_crash_once", &rig), 0);
    assert_eq!(rig.runs(), 2);
}

#[test]
fn a_child_killed_by_sigterm_is_not_respawned() {
    let rig = Rig::new(std::process::id(), "child_sigterm_death");
    assert_eq!(supervise_role("child_sigterm_death", &rig), 128 + 15);
    assert_eq!(rig.runs(), 1);
}

#[test]
fn exit_code_0_without_a_marker_is_not_respawned() {
    let rig = Rig::new(std::process::id(), "child_clean_exit");
    assert_eq!(supervise_role("child_clean_exit", &rig), 0);
    assert_eq!(rig.runs(), 1);
}

#[test]
fn exit_code_0_with_a_marker_is_respawned_once_and_the_line_is_printed() {
    use crate::web_catalog::tools::{run_raw, Invocation};
    let args = [
        "--exact",
        "app_supervisor_tests::supervisor_of_an_exit_zero_with_a_marker",
        "--ignored",
        "--nocapture",
        "--test-threads=1",
    ];
    let out = run_raw(
        Invocation::for_program(std::env::current_exe().unwrap(), args)
            .env("TMPDIR", std::env::temp_dir())
            .with_timeout(Duration::from_secs(60)),
    )
    .expect("the supervisor runs");
    assert_eq!(out.status.code(), Some(0), "{}", out.stderr);
    assert!(
        out.stderr
            .contains("Slimphonic stopped (exit code 0 with a project open); restarting"),
        "{}",
        out.stderr
    );
    assert!(out.stderr.contains("[runs] 2"), "{}", out.stderr);
}

#[test]
fn two_exits_with_code_0_and_a_marker_within_the_crash_window_are_respawned_only_once() {
    let rig = Rig::new(std::process::id(), "child_exit_zero_always");
    assert_eq!(supervise_role("child_exit_zero_always", &rig), 0);
    assert_eq!(rig.runs(), 2);
}

#[test]
fn the_behind_our_back_code_with_a_marker_is_respawned() {
    let rig = Rig::new(std::process::id(), "child_behind_our_back_once");
    assert_eq!(supervise_role("child_behind_our_back_once", &rig), 0);
    assert_eq!(rig.runs(), 2);
}

#[test]
fn code_143_with_a_marker_is_not_respawned() {
    let rig = Rig::new(std::process::id(), "child_exit_without_a_frame");
    assert_eq!(supervise_role("child_exit_without_a_frame", &rig), 143);
    assert_eq!(rig.runs(), 1);
}

#[test]
fn two_crashes_in_a_minute_stop_the_respawning() {
    let rig = Rig::new(std::process::id(), "child_crash_always");
    assert_eq!(supervise_role("child_crash_always", &rig), 128 + 6);
    assert_eq!(rig.runs(), 2);
}

#[test]
fn a_crash_without_a_marker_is_not_respawned() {
    let rig = Rig::new(std::process::id(), "child_crash_without_marker");
    assert_eq!(supervise_role("child_crash_without_marker", &rig), 128 + 6);
    assert_eq!(rig.runs(), 1);
}

/// Ends the supervisor process if the test fails before it does.
struct KillOnDrop(std::process::Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn the_parent_forwards_sigterm_to_the_child() {
    let mut supervisor = KillOnDrop(spawn_role("supervisor_waiting_for_a_terminate").unwrap());
    let rig = Rig {
        // The supervisor role's own temp root, where its rig sits.
        dir: std::env::temp_dir()
            .join(format!("slimphonic-test-{}", supervisor.0.id()))
            .join(format!(
                "slimphonic_supervisor_{}_child_waits_for_terminate",
                supervisor.0.id()
            )),
    };
    let until = Instant::now() + Duration::from_secs(30);
    while !rig.dir.join("ready").exists() {
        assert!(Instant::now() < until, "the fake child never became ready");
        std::thread::sleep(Duration::from_millis(20));
    }
    crate::platform::process::terminate(supervisor.0.id());
    let status = loop {
        if let Some(status) = supervisor.0.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < until, "the supervisor never ended");
        std::thread::sleep(Duration::from_millis(20));
    };
    // The child exits 0 on the forwarded signal; the supervisor returns that code.
    assert_eq!(status.code(), Some(0));
}

#[test]
fn smoke_zero_keeps_the_supervisor() {
    use crate::env_switch::{parse, parse_off_by_default};
    use std::ffi::OsStr;
    let wanted = |child: bool, smoke: Option<&str>, switch: Option<&str>| {
        let smoke = parse_off_by_default(smoke.map(OsStr::new)).unwrap();
        supervision_wanted(child, smoke, parse(switch.map(OsStr::new)).unwrap())
    };
    assert!(wanted(false, None, None));
    assert!(wanted(false, Some("0"), None), "SMOKE=0 is no smoke run");
    assert!(
        wanted(false, Some(""), None),
        "SMOKE= (empty) is no smoke run"
    );
    assert!(!wanted(false, Some("1"), None));
    assert!(!wanted(true, None, None), "the child never supervises");
    assert!(!wanted(false, None, Some("0")));
    assert!(wanted(false, None, Some("1")));
}
