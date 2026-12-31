//! `clap.log`: messages a hosted plugin logs through the host.
//!
//! The host's `log` callback is `[thread-safe]` and plugins call it from
//! `process()`, so it only copies the message into a fixed-capacity,
//! preallocated lock-free queue (`LogQueue`): no allocation, no lock, no
//! stdio. A long message is truncated, and one that finds the queue full
//! is dropped and counted. The GUI thread drains the queue once per frame
//! (`SlimphonicApp::drain_plugin_log`); `LogReporter` decides what reaches
//! the status bar, everything goes to stderr.

use crate::app_state::Severity;
use rt_handoff::BoundedMpsc;

/// Queue slots; a power of two (the index is masked).
const CAPACITY: usize = 64;
/// Bytes kept of a message; the rest is cut off (marked with "…").
const MAX_MESSAGE_BYTES: usize = 256;
/// Bytes kept of the plugin's display name.
const MAX_NAME_BYTES: usize = 64;

use clap_abi::{
    CLAP_LOG_DEBUG, CLAP_LOG_ERROR, CLAP_LOG_FATAL, CLAP_LOG_HOST_MISBEHAVING, CLAP_LOG_INFO,
    CLAP_LOG_PLUGIN_MISBEHAVING, CLAP_LOG_WARNING,
};

/// A plugin's display name as a fixed-size copy, made once at load so
/// the `log` callback can tag its message without allocating.
#[derive(Clone, Copy)]
pub(crate) struct LogName {
    bytes: [u8; MAX_NAME_BYTES],
    len: usize,
}

impl LogName {
    pub(crate) fn new(name: &str) -> Self {
        let mut len = name.len().min(MAX_NAME_BYTES);
        while !name.is_char_boundary(len) {
            len -= 1;
        }
        let mut bytes = [0u8; MAX_NAME_BYTES];
        bytes[..len].copy_from_slice(&name.as_bytes()[..len]);
        Self { bytes, len }
    }

    pub(crate) fn as_str(&self) -> &str {
        std::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }
}

#[derive(Clone, Copy)]
struct Entry {
    severity: i32,
    name: LogName,
    msg: [u8; MAX_MESSAGE_BYTES],
    len: usize,
    truncated: bool,
}

/// A bounded multi-producer queue of log entries
/// (`rt_handoff::BoundedMpsc`): any number of threads may log at once and
/// none ever waits on another. Built `const`, so the process-wide instance
/// is a plain static with nothing to initialise at runtime.
pub(crate) struct LogQueue {
    entries: BoundedMpsc<Entry, CAPACITY>,
}

impl LogQueue {
    pub(crate) const fn new() -> Self {
        Self {
            entries: BoundedMpsc::new(),
        }
    }

    /// Copies `msg` in (truncated to `MAX_MESSAGE_BYTES`); `false`, and
    /// counted, when the queue is full. Allocation-free and lock-free: safe
    /// on the audio thread.
    pub(crate) fn push(&self, severity: i32, name: &LogName, msg: &[u8]) -> bool {
        let len = msg.len().min(MAX_MESSAGE_BYTES);
        let mut entry = Entry {
            severity,
            name: *name,
            msg: [0; MAX_MESSAGE_BYTES],
            len,
            truncated: len < msg.len(),
        };
        entry.msg[..len].copy_from_slice(&msg[..len]);
        self.entries.try_push(entry)
    }

    /// Queues the warning for a `[main-thread]` host callback (`what`,
    /// such as "clap_host_timer_support.register_timer") that `name` made
    /// from another thread, assembled on the stack: that thread may be the
    /// audio thread.
    pub(crate) fn warn_off_main_thread(&self, name: &LogName, what: &str) {
        const SUFFIX: &[u8] = b" is [main-thread] but was called from another thread";
        let mut msg = [0u8; 160];
        let what = &what.as_bytes()[..what.len().min(msg.len() - SUFFIX.len())];
        msg[..what.len()].copy_from_slice(what);
        msg[what.len()..what.len() + SUFFIX.len()].copy_from_slice(SUFFIX);
        self.push(CLAP_LOG_WARNING, name, &msg[..what.len() + SUFFIX.len()]);
    }

    /// The oldest entry, if any. GUI thread.
    pub(crate) fn pop(&self) -> Option<LogMessage> {
        self.entries
            .pop()
            .map(|entry| LogMessage::from_entry(&entry))
    }

    /// Messages dropped on a full queue since the last call.
    pub(crate) fn take_dropped(&self) -> usize {
        self.entries.take_dropped()
    }
}

/// Where a hosted instance logs and the app drains: one queue for the process.
#[cfg(not(test))]
pub(crate) fn global_log() -> &'static LogQueue {
    static LOG: LogQueue = LogQueue::new();
    &LOG
}

/// In tests one per thread, the one that loads the plugin and runs its app, so no app shows
/// the lines of a test running beside it. Never freed: a plugin's thread may outlive a test.
#[cfg(test)]
pub(crate) fn global_log() -> &'static LogQueue {
    thread_local! {
        static LOG: &'static LogQueue = Box::leak(Box::new(LogQueue::new()));
    }
    LOG.with(|log| *log)
}

/// The bytes of the C string at `ptr`, read up to one byte past what
/// `LogQueue::push` keeps, so a truncation is still detected without
/// scanning an arbitrarily long message on the audio thread.
///
/// # Safety
/// `ptr` must be a readable, NUL-terminated C string.
pub(crate) unsafe fn bounded_c_bytes<'a>(ptr: *const std::ffi::c_char) -> &'a [u8] {
    let ptr = ptr as *const u8;
    let mut len = 0;
    while len <= MAX_MESSAGE_BYTES && *ptr.add(len) != 0 {
        len += 1;
    }
    std::slice::from_raw_parts(ptr, len)
}

/// One drained message.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LogMessage {
    pub severity: i32,
    pub plugin: String,
    pub text: String,
}

impl LogMessage {
    fn from_entry(entry: &Entry) -> Self {
        let bytes = &entry.msg[..entry.len];
        // A cut can split a UTF-8 sequence: keep the valid prefix.
        let text = match std::str::from_utf8(bytes) {
            Ok(text) => text.to_string(),
            Err(e) if entry.truncated => {
                String::from_utf8_lossy(&bytes[..e.valid_up_to()]).into_owned()
            }
            Err(_) => String::from_utf8_lossy(bytes).into_owned(),
        };
        let text = text.trim_end().to_string();
        Self {
            severity: entry.severity,
            plugin: entry.name.as_str().to_string(),
            text: if entry.truncated {
                format!("{text}…")
            } else {
                text
            },
        }
    }
}

fn severity_label(severity: i32) -> &'static str {
    match severity {
        CLAP_LOG_DEBUG => "debug",
        CLAP_LOG_INFO => "info",
        CLAP_LOG_WARNING => "warning",
        CLAP_LOG_ERROR => "error",
        CLAP_LOG_FATAL => "fatal",
        CLAP_LOG_HOST_MISBEHAVING => "host misbehaving",
        CLAP_LOG_PLUGIN_MISBEHAVING => "plugin misbehaving",
        _ => "log",
    }
}

/// The status-bar notice for `message`, if it has one: WARNING and worse only, the rest
/// stays on stderr.
pub(crate) fn status_notice(message: &LogMessage) -> Option<(Severity, String)> {
    let severity = match message.severity {
        CLAP_LOG_WARNING => Severity::Warn,
        CLAP_LOG_ERROR
        | CLAP_LOG_FATAL
        | CLAP_LOG_HOST_MISBEHAVING
        | CLAP_LOG_PLUGIN_MISBEHAVING => Severity::Error,
        _ => return None,
    };
    Some((severity, format!("{}: {}", message.plugin, message.text)))
}

/// GUI-side policy for drained messages: collapsing consecutive duplicates on stderr.
#[derive(Default)]
pub(crate) struct LogReporter {
    last_stderr: Option<LogMessage>,
    stderr_repeats: usize,
}

impl LogReporter {
    /// The stderr line for `message`, `None` while it repeats the last
    /// one (the count is printed with the next different message).
    pub(crate) fn stderr_line(&mut self, message: &LogMessage) -> Option<String> {
        if self.last_stderr.as_ref() == Some(message) {
            self.stderr_repeats += 1;
            return None;
        }
        let mut line = String::new();
        if self.stderr_repeats > 0 {
            line = format!(
                "[plugin log] (previous message repeated {} more times)\n",
                self.stderr_repeats
            );
        }
        self.stderr_repeats = 0;
        line.push_str(&format!(
            "[plugin log] {} {}: {}",
            message.plugin,
            severity_label(message.severity),
            message.text
        ));
        self.last_stderr = Some(message.clone());
        Some(line)
    }
}

/// The newest ERROR (or worse) each plugin logged, by display name: what a panel shows
/// in place of its controls when the plugin could not load what it plays (the Slim Piano's
/// missing sound sets). Per name, not per instance: the log carries only the name, so a
/// plugin that has reported a failure reports its recovery as an INFO message, which ends the
/// remembered error (`remember_error`). GUI thread.
static LAST_ERRORS: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());

/// Remembers `message` as its plugin's newest error when it is one; an INFO message from the
/// plugin forgets it (the plugin loaded fine since).
pub(crate) fn remember_error(message: &LogMessage) {
    use crate::lock::LockIgnorePoison;
    if message.severity != CLAP_LOG_INFO && message.severity < CLAP_LOG_ERROR {
        return;
    }
    let mut errors = LAST_ERRORS.lock_ignore_poison();
    errors.retain(|(plugin, _)| *plugin != message.plugin);
    if message.severity == CLAP_LOG_INFO {
        return;
    }
    errors.push((message.plugin.clone(), message.text.clone()));
}

/// The newest error `plugin` logged, if any.
pub(crate) fn last_error_of(plugin: &str) -> Option<String> {
    use crate::lock::LockIgnorePoison;
    let errors = LAST_ERRORS.lock_ignore_poison();
    errors
        .iter()
        .find(|(name, _)| name == plugin)
        .map(|(_, text)| text.clone())
}

/// Whether a plugin log line of `severity` is printed to stderr: DEBUG and INFO
/// only with `show_debug` (plugins probe for many optional interfaces and
/// log that, and an INFO line says nothing went wrong; it is noise for a user, Bram
/// 2026-10-18 and 2026-12-12), WARNING and worse always.
/// `SLIMPHONIC_PLUGIN_DEBUG=1`: plugins' DEBUG and INFO log lines and our own notes on what a plugin
/// asked for and did not get reach stderr, and plugins' stdout stays on the terminal
/// (`app_log.rs`). Read once.
pub(crate) fn plugin_debug() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| crate::env_switch::read_off_by_default("SLIMPHONIC_PLUGIN_DEBUG"))
}

pub(crate) fn shows_on_stderr(severity: i32, show_debug: bool) -> bool {
    severity > clap_abi::CLAP_LOG_INFO || show_debug
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(severity: i32, text: &str) -> LogMessage {
        LogMessage {
            severity,
            plugin: "Synth".to_string(),
            text: text.to_string(),
        }
    }

    #[test]
    fn messages_come_out_in_order_and_a_full_queue_counts_drops() {
        let queue = Box::new(LogQueue::new());
        let name = LogName::new("Synth");
        for i in 0..CAPACITY + 3 {
            let pushed = queue.push(CLAP_LOG_INFO, &name, format!("m{i}").as_bytes());
            assert_eq!(pushed, i < CAPACITY);
        }
        assert_eq!(queue.take_dropped(), 3);
        assert_eq!(queue.take_dropped(), 0);
        for i in 0..CAPACITY {
            assert_eq!(queue.pop().unwrap().text, format!("m{i}"));
        }
        assert!(queue.pop().is_none());
        // The slots are reusable after a full wrap.
        assert!(queue.push(CLAP_LOG_ERROR, &name, b"again"));
        let again = queue.pop().unwrap();
        assert_eq!(
            (again.severity, again.plugin.as_str()),
            (CLAP_LOG_ERROR, "Synth")
        );
    }

    #[test]
    fn long_messages_are_cut_on_a_character_boundary() {
        let queue = Box::new(LogQueue::new());
        let long = "é".repeat(MAX_MESSAGE_BYTES); // 2 bytes each
        let odd = format!("x{long}"); // the cut lands inside an "é"
        queue.push(CLAP_LOG_WARNING, &LogName::new("P"), odd.as_bytes());
        let text = queue.pop().unwrap().text;
        assert!(text.ends_with('…'));
        assert!(!text.contains('\u{FFFD}'));
        assert!(text.len() <= MAX_MESSAGE_BYTES + '…'.len_utf8());
    }

    #[test]
    fn many_threads_log_at_once_without_losing_or_mixing_entries() {
        let queue = std::sync::Arc::new(LogQueue::new());
        let threads: Vec<_> = (0..4)
            .map(|t| {
                let queue = queue.clone();
                std::thread::spawn(move || {
                    let name = LogName::new(&format!("T{t}"));
                    for i in 0..10 {
                        assert!(queue.push(CLAP_LOG_INFO, &name, format!("{t}:{i}").as_bytes()));
                    }
                })
            })
            .collect();
        threads.into_iter().for_each(|t| t.join().unwrap());
        let mut seen: Vec<_> = std::iter::from_fn(|| queue.pop()).collect();
        assert_eq!(seen.len(), 40);
        for m in &seen {
            assert_eq!(m.plugin, format!("T{}", &m.text[..1]));
        }
        seen.sort_by(|a, b| a.text.cmp(&b.text));
        seen.dedup();
        assert_eq!(seen.len(), 40);
    }

    #[test]
    fn only_warnings_and_worse_reach_the_status_bar() {
        assert_eq!(status_notice(&message(CLAP_LOG_DEBUG, "d")), None);
        assert_eq!(status_notice(&message(CLAP_LOG_INFO, "i")), None);
        assert_eq!(
            status_notice(&message(CLAP_LOG_WARNING, "w")),
            Some((Severity::Warn, "Synth: w".to_string()))
        );
        for severity in [
            CLAP_LOG_ERROR,
            CLAP_LOG_FATAL,
            CLAP_LOG_HOST_MISBEHAVING,
            CLAP_LOG_PLUGIN_MISBEHAVING,
        ] {
            assert_eq!(
                status_notice(&message(severity, "x")),
                Some((Severity::Error, "Synth: x".to_string()))
            );
        }
    }

    #[test]
    fn debug_and_info_lines_reach_stderr_only_when_asked() {
        for quiet in [CLAP_LOG_DEBUG, CLAP_LOG_INFO] {
            assert!(!super::shows_on_stderr(quiet, false));
            assert!(super::shows_on_stderr(quiet, true));
        }
        assert!(super::shows_on_stderr(clap_abi::CLAP_LOG_WARNING, false));
    }

    #[test]
    fn repeated_stderr_lines_are_collapsed() {
        let mut reporter = LogReporter::default();
        let m = message(CLAP_LOG_DEBUG, "tick");
        assert!(reporter.stderr_line(&m).is_some());
        assert!(reporter.stderr_line(&m).is_none());
        assert!(reporter.stderr_line(&m).is_none());
        let next = reporter
            .stderr_line(&message(CLAP_LOG_DEBUG, "tock"))
            .unwrap();
        assert!(next.contains("repeated 2 more times"), "{next}");
        assert!(next.ends_with("Synth debug: tock"), "{next}");
    }
}
