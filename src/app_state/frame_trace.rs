//! Where a slow GUI frame went: the app's frame starts a trace, each per-frame pass that can
//! block marks the time since the previous mark, and a frame past `SLOW_FRAME` writes one
//! line to `slimphonic.log` naming the marks that took any time. No allocation per frame.

use std::time::{Duration, Instant};

/// A frame longer than this is logged.
pub(crate) const SLOW_FRAME: Duration = Duration::from_millis(200);
/// A save longer than this is logged.
pub(crate) const SLOW_SAVE: Duration = Duration::from_millis(100);
/// A mark under this is left out of the line.
const LISTED_MARK: Duration = Duration::from_millis(5);
pub(crate) const MAX_MARKS: usize = 12;

pub(crate) struct FrameTrace {
    started: Instant,
    last: Instant,
    marks: [(&'static str, Duration); MAX_MARKS],
    len: usize,
}

impl Default for FrameTrace {
    fn default() -> Self {
        let now = Instant::now();
        FrameTrace {
            started: now,
            last: now,
            marks: [("", Duration::ZERO); MAX_MARKS],
            len: 0,
        }
    }
}

impl FrameTrace {
    pub(crate) fn start(&mut self) {
        self.start_at(Instant::now());
    }

    /// Forgets the time since the last mark: call before a pass about to be marked, so the
    /// code between two passes is not charged to the second.
    pub(crate) fn lap(&mut self) {
        self.lap_at(Instant::now());
    }

    /// Records what `name` took since the last mark or lap.
    pub(crate) fn mark(&mut self, name: &'static str) {
        self.mark_at(name, Instant::now());
    }

    /// The frame's line when it took longer than `SLOW_FRAME`.
    pub(crate) fn finish(&self) -> Option<String> {
        self.finish_at(Instant::now())
    }

    pub(crate) fn start_at(&mut self, now: Instant) {
        self.started = now;
        self.last = now;
        self.len = 0;
    }

    pub(crate) fn lap_at(&mut self, now: Instant) {
        self.last = now;
    }

    pub(crate) fn mark_at(&mut self, name: &'static str, now: Instant) {
        if self.len < MAX_MARKS {
            self.marks[self.len] = (name, now.saturating_duration_since(self.last));
            self.len += 1;
        }
        self.last = now;
    }

    pub(crate) fn finish_at(&self, now: Instant) -> Option<String> {
        let total = now.saturating_duration_since(self.started);
        (total > SLOW_FRAME).then(|| slow_frame_line(total, &self.marks[..self.len]))
    }
}

/// "slow frame 1840 ms: autosave 1795 ms, draw 32 ms": the marks of `LISTED_MARK` or more.
pub(crate) fn slow_frame_line(total: Duration, marks: &[(&str, Duration)]) -> String {
    let mut line = format!("slow frame {} ms", total.as_millis());
    let mut sep = ": ";
    for (name, took) in marks.iter().filter(|(_, took)| *took >= LISTED_MARK) {
        line.push_str(&format!("{sep}{name} {} ms", took.as_millis()));
        sep = ", ";
    }
    line
}

/// "slow save (Full) 3426 ms: 0 files copied (0.0 MB), 1262 checked (1268.0 MB read)".
pub(crate) fn slow_save_line(
    tier: &str,
    took: Duration,
    copies: crate::plugin_files::CopyCounts,
) -> String {
    let mb = |bytes: u64| bytes as f64 / (1024.0 * 1024.0);
    format!(
        "slow save ({tier}) {} ms: {} files copied ({:.1} MB), {} checked ({:.1} MB read)",
        took.as_millis(),
        copies.files,
        mb(copies.bytes),
        copies.checked,
        mb(copies.read)
    )
}

/// Writes `line` to the log (stderr is the log in a GUI run), stamped with the local time.
pub(crate) fn log(line: &str) {
    match crate::platform::stdout::local_time(std::time::SystemTime::now()) {
        Some(t) => eprintln!("[{:02}:{:02}:{:02}] {line}", t.hour, t.minute, t.second),
        None => eprintln!("{line}"),
    }
}
