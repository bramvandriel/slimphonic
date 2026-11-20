//! The app log's rules: the cap and rotation, the terminal copy, and (in child processes,
//! since the redirect takes the streams for good) a panic's message reaching the file.

use super::*;

fn at(day: u32, hour: u32) -> Option<LocalTime> {
    Some(LocalTime {
        year: 2026,
        month: 10,
        day,
        hour,
        minute: 0,
        second: 0,
    })
}

/// A scratch directory removed on drop, so a failing assert leaves nothing behind.
struct Rig(PathBuf);

impl Rig {
    fn new(tag: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("slimphonic_app_log_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Rig(dir)
    }

    fn log(&self) -> PathBuf {
        self.0.join(FILE_NAME)
    }

    fn previous(&self) -> PathBuf {
        self.0.join(format!("{FILE_NAME}{PREVIOUS_SUFFIX}"))
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn size(path: &Path) -> u64 {
    std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

#[test]
fn the_log_never_grows_past_its_cap() {
    let rig = Rig::new("cap");
    let cap = 1000;
    let mut log = RotatingLog::open(&rig.log(), cap).unwrap();
    for i in 0..500 {
        log.write(format!("line number {i:04}\n").as_bytes());
        assert!(size(&rig.log()) <= cap && size(&rig.previous()) <= cap);
    }
    assert!(size(&rig.previous()) > 0, "it rotated");
    let last = std::fs::read_to_string(rig.log()).unwrap();
    assert!(last.ends_with("line number 0499\n"), "{last}");
    // Only the two files exist.
    assert_eq!(std::fs::read_dir(&rig.0).unwrap().count(), 2);
}

#[test]
fn a_chunk_larger_than_the_cap_is_cut_to_it() {
    let rig = Rig::new("big");
    let mut log = RotatingLog::open(&rig.log(), 100).unwrap();
    log.write(&[b'x'; 5000]);
    assert!(size(&rig.log()) <= 100);
}

#[test]
fn what_an_earlier_session_left_counts_toward_the_cap_and_is_kept_in_the_previous_file() {
    let rig = Rig::new("append");
    std::fs::write(rig.log(), vec![b'a'; 90]).unwrap();
    let mut log = RotatingLog::open(&rig.log(), 100).unwrap();
    log.write(&[b'b'; 20]);
    assert_eq!(size(&rig.previous()), 90);
    assert_eq!(size(&rig.log()), 20);
}

#[test]
fn stderr_still_reaches_the_terminal() {
    let rig = Rig::new("tee");
    let log: SharedLog = Arc::new(Mutex::new(
        RotatingLog::open(&rig.log(), CAP_BYTES).unwrap(),
    ));
    let mut terminal = Vec::new();
    drain(
        std::io::Cursor::new(b"[slimphonic] a status line\n".to_vec()),
        Some(&mut terminal),
        &log,
    );
    assert_eq!(terminal, b"[slimphonic] a status line\n");
    let text = std::fs::read_to_string(rig.log()).unwrap();
    assert_eq!(text, "[slimphonic] a status line\n");
}

#[test]
fn a_stream_without_a_terminal_copy_reaches_only_the_log() {
    let rig = Rig::new("only");
    let log: SharedLog = Arc::new(Mutex::new(
        RotatingLog::open(&rig.log(), CAP_BYTES).unwrap(),
    ));
    drain(
        std::io::Cursor::new(b"plugin banner\n".to_vec()),
        None::<Vec<u8>>,
        &log,
    );
    assert_eq!(
        std::fs::read_to_string(rig.log()).unwrap(),
        "plugin banner\n"
    );
}

#[test]
fn the_header_names_the_local_start_time() {
    let header = session_header(at(1, 7));
    assert_eq!(header, "=== Slimphonic started 2026-10-01 07:00 ===\n");
    assert_eq!(session_header(None), "=== Slimphonic started ===\n");
}

/// Set to a log path, the ignored test below is the child of the next ones.
const CHILD_ENV: &str = "SLIMPHONIC_APP_LOG_TEST_LOG";

#[test]
#[ignore = "run as a child process by the redirect tests below"]
fn redirect_child() {
    let Some(path) = std::env::var_os(CHILD_ENV) else {
        return;
    };
    redirect(Path::new(&path), true).unwrap();
    let mut out = std::io::stdout();
    out.write_all(b"chatter from a plugin\n").unwrap();
    out.flush().unwrap();
    eprintln!("a status line");
    let caught = std::panic::catch_unwind(|| panic!("the caught panic"));
    assert!(caught.is_err());
    // The drain threads write it to the file.
    std::thread::sleep(std::time::Duration::from_millis(300));
}

/// Runs `redirect_child` in a child process (the redirect takes fds 1 and 2 for good).
fn run_child(rig: &Rig) -> std::process::Output {
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "app_log::tests::redirect_child",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD_ENV, rig.0.join("nested").join(FILE_NAME))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    output
}

#[test]
fn the_redirect_moves_stdout_into_the_log_and_copies_stderr() {
    let rig = Rig::new("redirect");
    let output = run_child(&rig);
    let log = std::fs::read_to_string(rig.0.join("nested").join(FILE_NAME)).unwrap();
    assert!(log.starts_with("=== Slimphonic started "), "{log}");
    assert!(log.contains("chatter from a plugin\n"), "{log}");
    assert!(log.contains("a status line\n"), "{log}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.contains("chatter from a plugin"), "{stdout}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("a status line\n"), "{stderr}");
}

#[test]
fn a_panic_message_reaches_the_log() {
    let rig = Rig::new("panic");
    run_child(&rig);
    let log = std::fs::read_to_string(rig.0.join("nested").join(FILE_NAME)).unwrap();
    assert!(log.contains("the caught panic"), "{log}");
    assert!(log.contains("src/app_log/tests.rs:"), "the location: {log}");
}
