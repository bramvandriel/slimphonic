//! The relaunch supervisor: the first process of a normal start runs the app as its own child
//! and starts it again once when it crashes with a project open, so the recovered project
//! (`app_session_marker.rs`) appears without the user starting anything. The parent owns no
//! window, audio or settings.

use std::ffi::OsString;
use std::path::Path;
use std::process::{Child, ExitStatus};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use crate::{platform, web_catalog::tools};

/// Whether this process, if it is the first of a start, should supervise: not the child, not a
/// smoke run, not switched off.
pub(crate) fn supervision_wanted(child: bool, smoke: bool, switched_on: bool) -> bool {
    !child && !smoke && switched_on
}

/// Marks the child process: it runs the app itself.
const CHILD_ENV: &str = "SLIMPHONIC_CHILD";

/// Pause before a respawn, so a crash that comes from the system's state is not retried at once.
const RESPAWN_DELAY: Duration = Duration::from_secs(1);

/// A second crash this soon after the first ends the respawning.
const CRASH_WINDOW: Duration = Duration::from_secs(60);

/// The running child's pid for the terminate forwarder (0 between children).
static CHILD_PID: AtomicU32 = AtomicU32::new(0);

/// `Some(exit code)` when this process was the supervisor and its child has ended for good;
/// `None` when this process runs the app (the child, a smoke run, a test, or the supervisor
/// switched off with `SLIMPHONIC_SUPERVISOR=0`).
pub(crate) fn supervise() -> Option<i32> {
    if cfg!(test)
        || !supervision_wanted(
            std::env::var_os(CHILD_ENV).is_some(),
            crate::app_smoke::requested(),
            crate::env_switch::read("SLIMPHONIC_SUPERVISOR"),
        )
    {
        return None;
    }
    let exe = platform::process::own_executable().ok()?;
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    platform::signals::on_terminate(forward_terminate);
    let sessions = crate::settings::sessions_dir();
    Some(run(
        || {
            // Only this process starts children, so the flag may stay set.
            std::env::set_var(CHILD_ENV, "1");
            tools::spawn_inheriting(&exe, &args)
        },
        |pid| {
            sessions
                .as_deref()
                .is_some_and(|dir| marker_exists(dir, pid))
        },
        RESPAWN_DELAY,
    ))
}

fn marker_exists(sessions: &Path, pid: u32) -> bool {
    crate::app_state::session_marker::file_for(sessions, pid).exists()
}

pub(crate) fn forward_terminate() {
    let pid = CHILD_PID.load(Ordering::SeqCst);
    if pid != 0 {
        platform::process::terminate(pid);
    }
}

/// How the child ended, for the line and the code the parent returns.
fn describe(status: &ExitStatus) -> (String, i32) {
    match platform::process::exit_signal(status) {
        Some(signal) => (format!("signal {signal}"), 128 + signal),
        None => {
            let code = status.code().unwrap_or(1);
            (format!("exit code {code}"), code)
        }
    }
}

/// Runs children from `spawn` until one ends for good and returns the code to exit with.
/// A crash respawns once after `delay`, when `has_marker(child pid)` says the child had a
/// project open and no earlier crash is within `CRASH_WINDOW`. A crash is any end with the
/// marker left that is neither a deliberate signal nor `EXIT_WITHOUT_A_FRAME`: a clean quit
/// removes the marker before its exit, so code 0 with the marker still there is an `exit` or
/// `_exit` behind the app's back (a plugin), as is `EXIT_BEHIND_OUR_BACK`.
pub(crate) fn run(
    mut spawn: impl FnMut() -> std::io::Result<Child>,
    has_marker: impl Fn(u32) -> bool,
    delay: Duration,
) -> i32 {
    let mut last_crash: Option<Instant> = None;
    loop {
        let mut child = match spawn() {
            Ok(child) => child,
            Err(e) => {
                eprintln!("Slimphonic could not start: {e}");
                return 1;
            }
        };
        let pid = child.id();
        CHILD_PID.store(pid, Ordering::SeqCst);
        let status = child.wait();
        CHILD_PID.store(0, Ordering::SeqCst);
        let Ok(status) = status else {
            return 1;
        };
        let (what, code) = describe(&status);
        let deliberate = match platform::process::exit_signal(&status) {
            Some(signal) => platform::process::is_deliberate_signal(signal),
            None => code == crate::app_session_marker::EXIT_WITHOUT_A_FRAME,
        };
        if deliberate || !has_marker(pid) {
            return code;
        }
        let what = if status.success() {
            format!("{what} with a project open")
        } else {
            what
        };
        if last_crash.is_some_and(|at| at.elapsed() < CRASH_WINDOW) {
            return code;
        }
        last_crash = Some(Instant::now());
        eprintln!("Slimphonic stopped ({what}); restarting");
        std::thread::sleep(delay);
    }
}
