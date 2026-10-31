//! What hosted plugins print to stdout (start-up banners, debug chatter from their C code)
//! goes to `~/.cache/slimphonic/plugin-output.log` instead of the terminal, so the
//! terminal keeps the app's own messages, which go to stderr. Only in the normal GUI run:
//! the smoke run's report and `SLIMPHONIC_PLUGIN_DEBUG=1` keep stdout on the terminal.
//!
//! The log never grows past `CAP_BYTES`: the first start on a new day (or once the log is
//! nearly full) clears it, and a session stops writing at the cap.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use crate::platform::stdout::{local_time, stdout_into_pipe, LocalTime};

const FILE_NAME: &str = "plugin-output.log";
/// The most the log holds, earlier sessions of the day included.
pub(crate) const CAP_BYTES: u64 = 5 * 1024 * 1024;
const CAPPED_NOTE: &str = "=== the log is full: the rest of this session's output is dropped ===\n";

/// `~/.cache/slimphonic/plugin-output.log`.
pub(crate) fn log_path() -> Option<PathBuf> {
    Some(dirs::cache_dir()?.join("slimphonic").join(FILE_NAME))
}

/// Whether this start clears the log earlier runs left: it was last written on another day
/// (or either day is unknown), or it is nine tenths full, so a session after a full one
/// still has room.
pub(crate) fn starts_fresh(
    written: Option<LocalTime>,
    today: Option<LocalTime>,
    size: u64,
) -> bool {
    match (written, today) {
        (Some(written), Some(today)) => written.day() != today.day() || size >= CAP_BYTES / 10 * 9,
        _ => true,
    }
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

/// Passes whole chunks on to `out` while they fit under `cap` bytes in total (counting what
/// the file held already); the first that does not ends the writing with `CAPPED_NOTE`,
/// which always fits, since `cap` keeps room for it.
pub(crate) struct CappedWriter<W: Write> {
    out: W,
    written: u64,
    cap: u64,
    full: bool,
}

impl<W: Write> CappedWriter<W> {
    pub(crate) fn new(out: W, already: u64, cap: u64) -> Self {
        CappedWriter {
            out,
            written: already,
            cap: cap.saturating_sub(CAPPED_NOTE.len() as u64),
            full: false,
        }
    }

    pub(crate) fn write(&mut self, bytes: &[u8]) {
        if self.full {
            return;
        }
        let len = bytes.len() as u64;
        if self.written + len > self.cap {
            self.full = true;
            let _ = self.out.write_all(CAPPED_NOTE.as_bytes());
        } else {
            self.written += len;
            let _ = self.out.write_all(bytes);
        }
        let _ = self.out.flush();
    }
}

/// Opens the log for this session: cleared when `starts_fresh` says so, else appended to;
/// the size it starts at.
fn open_log(path: &Path) -> std::io::Result<(std::fs::File, u64)> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let (written, size) = match std::fs::metadata(path) {
        Ok(meta) => (meta.modified().ok().and_then(local_time), meta.len()),
        Err(_) => (None, 0),
    };
    let fresh = starts_fresh(written, local_time(std::time::SystemTime::now()), size);
    let file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(!fresh)
        .truncate(fresh)
        .open(path)?;
    Ok((file, if fresh { 0 } else { size }))
}

/// In the normal GUI run, moves stdout into the log (see the module doc) and says where on
/// stderr; on any failure stdout stays where it was and the reason goes to stderr.
pub(crate) fn redirect_for_gui_run() {
    if crate::app_smoke::requested() || crate::plugin_log::plugin_debug() {
        return;
    }
    let Some(path) = log_path() else {
        return;
    };
    if let Err(e) = redirect(&path) {
        eprintln!(
            "[slimphonic] plugin output stays on the terminal: {}: {e}",
            path.display()
        );
    }
}

fn redirect(path: &Path) -> std::io::Result<()> {
    let (file, size) = open_log(path)?;
    let mut writer = CappedWriter::new(file, size, CAP_BYTES);
    writer.write(session_header(local_time(std::time::SystemTime::now())).as_bytes());
    // What the app buffered so far still goes where it was headed.
    let _ = std::io::stdout().flush();
    let mut pipe = stdout_into_pipe()?;
    std::thread::Builder::new()
        .name("plugin-output".into())
        .spawn(move || {
            // Drains for the whole run, full or not, so a plugin's write never blocks.
            let mut buffer = [0u8; 8192];
            loop {
                match pipe.read(&mut buffer) {
                    Ok(0) => return,
                    Ok(n) => writer.write(&buffer[..n]),
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => return,
                }
            }
        })?;
    eprintln!(
        "[slimphonic] plugin output goes to {} (SLIMPHONIC_PLUGIN_DEBUG=1 keeps it here)",
        path.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests;
