//! The app's own messages (stderr: status lines, plugin failures, a caught panic with its
//! file and line) and what hosted plugins print to stdout (start-up banners, debug chatter
//! from their C code) are also written to `~/.cache/slimphonic/slimphonic.log`, so a crash
//! leaves a trace without a terminal. Stderr still reaches the terminal as before; stdout
//! goes to the log only, so the terminal keeps the app's messages. Only in the normal GUI
//! run: the smoke run's report stays on the terminal, and so does stdout with
//! `SLIMPHONIC_PLUGIN_DEBUG=1`.
//!
//! The log never takes more than twice `CAP_BYTES`: when the next write would pass the cap,
//! the file becomes `slimphonic.log.1` (replacing the older one) and a new one starts, so the
//! last session's tail survives a restart after a crash. Nothing on the audio thread writes
//! it: the drain threads read the pipes the streams point at.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use crate::platform::stdout::{local_time, stream_into_pipe, LocalTime, Stream};

const FILE_NAME: &str = "slimphonic.log";
const PREVIOUS_SUFFIX: &str = ".1";
/// The most one file holds. 2 MB is some 20,000 lines, far more than a session's messages
/// (a panic is a few lines), so a full file means a spamming plugin, and the cap keeps the
/// two files together under 4 MB.
pub(crate) const CAP_BYTES: u64 = 2 * 1024 * 1024;

/// `~/.cache/slimphonic`: the log's folder, and the crash records' parent.
pub(crate) fn cache_dir() -> Option<PathBuf> {
    Some(dirs::cache_dir()?.join("slimphonic"))
}

/// `~/.cache/slimphonic/slimphonic.log`.
pub(crate) fn log_path() -> Option<PathBuf> {
    Some(cache_dir()?.join(FILE_NAME))
}

/// "=== Slimphonic started 2026-10-31 21:14 ===".
pub(crate) fn session_header(now: Option<LocalTime>) -> String {
    match now {
        Some(t) => format!(
            "=== Slimphonic started {}-{:02}-{:02} {:02}:{:02} ===\n",
            t.year, t.month, t.day, t.hour, t.minute
        ),
        None => "=== Slimphonic started ===\n".to_string(),
    }
}

/// The log file, appended to across sessions and rotated to `<name>.1` before a write would
/// pass `cap`. If a rotation fails the log stops writing: it never grows past the cap.
pub(crate) struct RotatingLog {
    path: PathBuf,
    file: Option<std::fs::File>,
    size: u64,
    cap: u64,
}

impl RotatingLog {
    pub(crate) fn open(path: &Path, cap: u64) -> std::io::Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        let size = file.metadata()?.len();
        Ok(RotatingLog {
            path: path.to_path_buf(),
            file: Some(file),
            size,
            cap,
        })
    }

    fn previous_path(&self) -> PathBuf {
        let mut name = self.path.clone().into_os_string();
        name.push(PREVIOUS_SUFFIX);
        PathBuf::from(name)
    }

    fn rotate(&mut self) {
        self.file = None;
        if std::fs::rename(&self.path, self.previous_path()).is_err() {
            // The old file must not stay full: removing it loses its text, which beats a
            // log that stops or grows.
            let _ = std::fs::remove_file(&self.path);
        }
        self.file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .ok();
        self.size = 0;
    }

    pub(crate) fn write(&mut self, bytes: &[u8]) {
        // A chunk larger than the cap (never from the drain's 8 KB reads) is cut to it.
        let bytes = &bytes[..bytes.len().min(self.cap as usize)];
        if self.size + bytes.len() as u64 > self.cap {
            self.rotate();
        }
        let Some(file) = self.file.as_mut() else {
            return;
        };
        if file.write_all(bytes).is_ok() {
            self.size += bytes.len() as u64;
        } else {
            self.file = None;
        }
    }
}

type SharedLog = Arc<Mutex<RotatingLog>>;

fn write_log(log: &SharedLog, bytes: &[u8]) {
    log.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .write(bytes);
}

/// Reads `pipe` until it closes, passing every chunk to `terminal` (when the stream is one
/// the terminal keeps) and to the log. Runs for the whole run, so a writer never blocks.
fn drain(mut pipe: impl Read, mut terminal: Option<impl Write>, log: &SharedLog) {
    let mut buffer = [0u8; 8192];
    loop {
        match pipe.read(&mut buffer) {
            Ok(0) => return,
            Ok(n) => {
                if let Some(terminal) = terminal.as_mut() {
                    let _ = terminal.write_all(&buffer[..n]);
                    let _ = terminal.flush();
                }
                write_log(log, &buffer[..n]);
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return,
        }
    }
}

/// Moves `stream` into the log (see the module doc), with the terminal keeping a copy when
/// `to_terminal`; on failure the stream stays where it was and the reason goes to stderr.
fn capture(stream: Stream, to_terminal: bool, log: &SharedLog) -> std::io::Result<()> {
    let redirected = stream_into_pipe(stream)?;
    let log = Arc::clone(log);
    let terminal = to_terminal.then_some(redirected.original);
    let name = match stream {
        Stream::Stdout => "log-stdout",
        Stream::Stderr => "log-stderr",
    };
    // no settings on this thread: drains a pipe into the log it is given
    std::thread::Builder::new()
        .name(name.into())
        .spawn(move || drain(redirected.pipe, terminal, &log))?;
    Ok(())
}

/// In the normal GUI run, starts the log (see the module doc) and says where on stderr.
pub(crate) fn redirect_for_gui_run() {
    if crate::app_smoke::requested() {
        return;
    }
    let Some(path) = log_path() else {
        return;
    };
    if let Err(e) = redirect(&path, !crate::plugin_log::plugin_debug()) {
        eprintln!(
            "[slimphonic] messages stay on the terminal: {}: {e}",
            path.display()
        );
    }
}

/// Opens the log and moves stderr (kept on the terminal too) and, when `plugin_stdout`,
/// stdout into it.
fn redirect(path: &Path, plugin_stdout: bool) -> std::io::Result<()> {
    let mut log = RotatingLog::open(path, CAP_BYTES)?;
    log.write(session_header(local_time(std::time::SystemTime::now())).as_bytes());
    let log: SharedLog = Arc::new(Mutex::new(log));
    // What the app buffered so far still goes where it was headed.
    let _ = std::io::stdout().flush();
    if plugin_stdout {
        capture(Stream::Stdout, false, &log)?;
    }
    // The note goes out before stderr is taken, so it reaches the terminal directly.
    eprintln!(
        "[slimphonic] messages are also written to {}",
        path.display()
    );
    capture(Stream::Stderr, true, &log)
}

#[cfg(test)]
mod tests;
