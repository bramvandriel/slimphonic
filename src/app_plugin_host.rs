//! Per-frame host services for hosted plugins beyond their parameters
//! (`app_tracks::poll_plugin_params`): the `clap.log` drain.

use crate::{plugin_log, SlimphonicApp};

impl SlimphonicApp {
    /// Empties the process-wide `clap.log` queue: everything to stderr
    /// (consecutive repeats collapsed), WARNING and worse to the status
    /// bar through `LogReporter`'s dedupe and rate limit. Once per frame.
    pub(crate) fn drain_plugin_log(&mut self) {
        let dropped = plugin_log::GLOBAL_LOG.take_dropped();
        if dropped > 0 {
            eprintln!("[plugin log] {dropped} message(s) dropped: the queue was full");
        }
        let now = std::time::Instant::now();
        while let Some(message) = plugin_log::GLOBAL_LOG.pop() {
            if let Some(line) = self.plugin_log.stderr_line(&message) {
                eprintln!("{line}");
            }
            if let Some(status) = self.plugin_log.status_for(&message, now) {
                self.status_message = Some(status);
            }
        }
    }
}
