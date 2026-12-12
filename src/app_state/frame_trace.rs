//! Where a slow GUI frame went: the app's frame starts a trace, each per-frame pass that can
//! block marks the time since the previous mark, and a frame past `SLOW_FRAME` writes one
//! line to `slimphonic.log` naming the marks that took any time, and the one editor window
//! that took 100 ms or more, by name. No allocation in a fast frame: a window's name is built
//! only once it is known to be slow.

use std::time::{Duration, Instant};

/// A frame longer than this is logged.
pub(crate) const SLOW_FRAME: Duration = Duration::from_millis(200);
/// A save longer than this is logged.
pub(crate) const SLOW_SAVE: Duration = Duration::from_millis(100);
/// A mark under this is left out of the line.
const LISTED_MARK: Duration = Duration::from_millis(5);
/// A window drawn for longer than this is a candidate for the line's "slowest window".
pub(crate) const SLOW_WINDOW: Duration = Duration::from_millis(100);
/// A GUI-thread job (a kit import, a sample decode) longer than this is logged on its own.
pub(crate) const SLOW_JOB: Duration = Duration::from_millis(200);
pub(crate) const MAX_MARKS: usize = 24;

pub(crate) struct FrameTrace {
    started: Instant,
    last: Instant,
    marks: [(&'static str, Duration); MAX_MARKS],
    len: usize,
    /// The slowest window this frame over `SLOW_WINDOW`: its name and its draw time.
    slowest_window: Option<(String, Duration)>,
    /// Time spent in native plugin GUI service this frame (`add_native_gui_time`), counted
    /// again inside the window marks it happened in.
    native_gui: Duration,
}

thread_local! {
    /// The GUI thread's native plugin GUI time since the frame started.
    static NATIVE_GUI: std::cell::Cell<Duration> = const { std::cell::Cell::new(Duration::ZERO) };
}

/// Adds `took` to this frame's native plugin GUI time (a plugin's own main-thread work, the
/// pump and the embedding, not the generic panel drawn beside it).
pub(crate) fn add_native_gui_time(took: Duration) {
    NATIVE_GUI.with(|t| t.set(t.get() + took));
}

impl Default for FrameTrace {
    fn default() -> Self {
        let now = Instant::now();
        FrameTrace {
            started: now,
            last: now,
            marks: [("", Duration::ZERO); MAX_MARKS],
            len: 0,
            slowest_window: None,
            native_gui: Duration::ZERO,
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

    /// Notes that one window took `took` to draw; `name` runs only when that is the slowest
    /// window over `SLOW_WINDOW` so far this frame.
    pub(crate) fn note_window(&mut self, took: Duration, name: impl FnOnce() -> String) {
        let slower = self
            .slowest_window
            .as_ref()
            .is_none_or(|(_, best)| took > *best);
        if took >= SLOW_WINDOW && slower {
            self.slowest_window = Some((name(), took));
        }
    }

    /// The frame's line when it took longer than `SLOW_FRAME`.
    pub(crate) fn finish(&mut self) -> Option<String> {
        self.note_native_gui(NATIVE_GUI.with(|t| t.replace(Duration::ZERO)));
        self.finish_at(Instant::now())
    }

    /// Sets the native plugin GUI time the line names.
    pub(crate) fn note_native_gui(&mut self, took: Duration) {
        self.native_gui = took;
    }

    pub(crate) fn start_at(&mut self, now: Instant) {
        self.started = now;
        self.last = now;
        self.len = 0;
        self.slowest_window = None;
        self.native_gui = Duration::ZERO;
        NATIVE_GUI.with(|t| t.set(Duration::ZERO));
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
        (total > SLOW_FRAME).then(|| {
            let mut line = slow_frame_line(total, &self.marks[..self.len]);
            if self.native_gui >= LISTED_MARK {
                line.push_str(&format!(
                    ", native gui {} ms (inside the windows)",
                    self.native_gui.as_millis()
                ));
            }
            if let Some((name, took)) = &self.slowest_window {
                line.push_str(&slowest_window_suffix(name, *took));
            }
            line
        })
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

/// "; slowest window: Drum Kit (Track 3) 7500 ms", the end of a slow frame's line.
pub(crate) fn slowest_window_suffix(name: &str, took: Duration) -> String {
    format!("; slowest window: {name} {} ms", took.as_millis())
}

/// "slow job kit import 1800 ms: /home/x/kit.sfz", or `None` when `took` is within `SLOW_JOB`.
pub(crate) fn slow_job_line(name: &str, took: Duration, detail: &str) -> Option<String> {
    (took > SLOW_JOB).then(|| format!("slow job {name} {} ms: {detail}", took.as_millis()))
}

/// Logs a GUI-thread job that took longer than `SLOW_JOB`; `detail` is built only then.
pub(crate) fn log_slow_job(name: &str, took: Duration, detail: impl FnOnce() -> String) {
    if took > SLOW_JOB {
        if let Some(line) = slow_job_line(name, took, &detail()) {
            log(&line);
        }
    }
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

/// A burst of stream errors becomes one line per `STREAM_ERROR_LINE_GAP_SECS`.
const STREAM_ERROR_LINE_GAP_SECS: f64 = 1.0;

/// What the log says about `count` stream errors since its last line; `last` is the newest
/// error's message. One error keeps its message as the line; more are counted.
pub(crate) fn stream_error_line(count: u64, last: &str) -> String {
    if count == 1 {
        format!("audio stream error: {last}")
    } else {
        format!("audio stream errors: {count} in the last second (last: {last})")
    }
}

/// Which stream errors the log has already said. The error callback only counts and stores
/// the message (it may run on the audio thread); the GUI's per-frame pass prints.
#[derive(Default)]
pub(crate) struct StreamErrorLog {
    logged: u64,
    last_line_at: f64,
}

impl StreamErrorLog {
    /// The line to write now, if errors arrived since the last one and a second has passed
    /// since it. `total` is the engine's running count; `message` fetches the newest message
    /// (taken only when a line is due).
    pub(crate) fn due(
        &mut self,
        now: f64,
        total: u64,
        message: impl FnOnce() -> Option<String>,
    ) -> Option<String> {
        if total <= self.logged || now - self.last_line_at < STREAM_ERROR_LINE_GAP_SECS {
            return None;
        }
        let count = total - self.logged;
        self.logged = total;
        self.last_line_at = now;
        let last = message().unwrap_or_default();
        Some(stream_error_line(count, &last))
    }
}

/// Whether `SLIMPHONIC_FRAME_LOG` asks for one `[frames]` line a second (read once).
pub(crate) fn frame_log_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| crate::env_switch::read_off_by_default("SLIMPHONIC_FRAME_LOG"))
}

/// Counts the GUI's frames for `SLIMPHONIC_FRAME_LOG`. A window is the frames from the first
/// one to the first at or past a second later.
#[derive(Default)]
pub(crate) struct FrameCounter {
    /// When the window's first frame was drawn; `None` between windows.
    second_start: Option<Instant>,
    /// Frames in the window so far, the newest included.
    count: u32,
    last_frame: Option<Instant>,
}

impl FrameCounter {
    /// Counts the frame drawn at `now`. Returns the line when the window is a second old, or
    /// when this frame came after a silent gap of over a second (then the line counts just this
    /// frame and says how long the gap was).
    pub(crate) fn frame(&mut self, now: Instant) -> Option<String> {
        let silent = self
            .last_frame
            .map(|last| now.saturating_duration_since(last))
            .filter(|gap| *gap > Duration::from_secs(1));
        self.last_frame = Some(now);
        if silent.is_some() {
            self.count = 0;
            self.second_start = None;
        }
        let start = *self.second_start.get_or_insert(now);
        self.count += 1;
        if silent.is_none() && now.saturating_duration_since(start) < Duration::from_secs(1) {
            return None;
        }
        let line = match silent {
            Some(gap) => format!(
                "[frames] {} in the last second (after {} s without a frame)",
                self.count,
                gap.as_secs()
            ),
            None => format!("[frames] {} in the last second", self.count),
        };
        self.count = 0;
        self.second_start = None;
        Some(line)
    }
}

/// Writes `line` to the log (stderr is the log in a GUI run), stamped with the local time.
pub(crate) fn log(line: &str) {
    match crate::platform::stdout::local_time(std::time::SystemTime::now()) {
        Some(t) => eprintln!("[{:02}:{:02}:{:02}] {line}", t.hour, t.minute, t.second),
        None => eprintln!("{line}"),
    }
}
