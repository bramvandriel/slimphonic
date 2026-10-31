//! The plugin output log's rules: when a start clears it, and the cap. The redirect itself
//! is not run here: it would take the test harness's own stdout.

use super::*;

fn at(day: u32, hour: u32) -> Option<LocalTime> {
    Some(LocalTime {
        year: 2026,
        month: 10,
        day,
        hour,
        minute: 0,
    })
}

#[test]
fn the_first_start_of_a_day_clears_the_log_and_later_ones_append() {
    assert!(starts_fresh(at(30, 23), at(31, 0), 10), "a new day");
    assert!(!starts_fresh(at(31, 8), at(31, 22), 10), "the same day");
    assert!(starts_fresh(None, at(31, 8), 10), "unknown write time");
    assert!(starts_fresh(at(31, 8), None, 10), "unknown clock");
}

#[test]
fn a_nearly_full_log_is_cleared_even_on_the_same_day() {
    assert!(!starts_fresh(at(31, 8), at(31, 9), CAP_BYTES / 2));
    assert!(starts_fresh(at(31, 8), at(31, 9), CAP_BYTES - 100));
}

#[test]
fn the_writer_stops_at_the_cap_with_one_note_and_never_passes_it() {
    let cap = 200;
    let mut writer = CappedWriter::new(Vec::new(), 0, cap);
    for _ in 0..50 {
        writer.write(b"0123456789\n");
    }
    let out = String::from_utf8(writer.out.clone()).unwrap();
    assert!(out.len() as u64 <= cap, "{} bytes", out.len());
    assert!(out.ends_with(CAPPED_NOTE));
    assert_eq!(out.matches(CAPPED_NOTE).count(), 1);
    assert!(out.starts_with("0123456789\n"));
}

#[test]
fn what_the_file_held_already_counts_toward_the_cap() {
    let mut writer = CappedWriter::new(Vec::new(), CAP_BYTES - 10, CAP_BYTES);
    writer.write(b"a line that no longer fits\n");
    assert_eq!(writer.out, CAPPED_NOTE.as_bytes());
}

#[test]
fn the_header_names_the_local_start_time() {
    let header = session_header(at(1, 7));
    assert_eq!(header, "=== Slimphonic started 2026-10-01 07:00 ===\n");
    assert_eq!(session_header(None), "=== Slimphonic started ===\n");
}

/// Set to a log path, the ignored test below is the child of the next one.
const CHILD_ENV: &str = "SLIMPHONIC_PLUGIN_OUTPUT_TEST_LOG";

#[test]
#[ignore = "run as a child process by the_redirect_moves_stdout_into_the_log"]
fn redirect_child() {
    let Some(path) = std::env::var_os(CHILD_ENV) else {
        return;
    };
    redirect(Path::new(&path)).unwrap();
    let mut out = std::io::stdout();
    out.write_all(b"chatter from a plugin\n").unwrap();
    out.flush().unwrap();
    // The reader thread writes it to the file.
    std::thread::sleep(std::time::Duration::from_millis(300));
}

/// In a child process (the redirect takes fd 1 for good): what it prints after the redirect
/// lands in the log under the session header, not on its stdout.
#[test]
fn the_redirect_moves_stdout_into_the_log() {
    let dir = std::env::temp_dir().join(format!("slimphonic_plugin_output_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("nested").join(FILE_NAME);
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "plugin_output::tests::redirect_child",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD_ENV, &path)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let log = std::fs::read_to_string(&path).unwrap();
    assert!(log.starts_with("=== Slimphonic started "), "{log}");
    assert!(log.contains("chatter from a plugin\n"), "{log}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.contains("chatter from a plugin"), "{stdout}");
    let _ = std::fs::remove_dir_all(&dir);
}
