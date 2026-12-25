//! The performance readouts: the audio watchdog's heartbeat, the output-link check, the
//! real-time warnings, the Audio popup's worker count and the CPU dropdown's averages. Written by the per-frame
//! passes in `app_transport.rs`, `app_plugin_host.rs` and the top bar's CPU light. Also the
//! suspend inhibitor `app_transport.rs`'s per-frame pass holds while the app plays.

use crate::{app_transport, metering};

pub(crate) struct PerfReadouts {
    /// The watchdog's last heartbeat reading and when it was seen.
    pub(crate) audio_last_heartbeat: u64,
    pub(crate) audio_last_heartbeat_seen_at: f64,
    /// Watchdog rebuilds in a row after which the stream still processed no block: each
    /// doubles the wait before the next (`app_transport::watchdog_wait_secs`).
    pub(crate) watchdog_failures: u32,
    /// `ui_time` of the low-latency driver's latest own requests for a restart and stalls.
    pub(crate) driver_resets: Vec<f64>,
    /// `ui_time` the low-latency driver was lost at, while the watchdog tries it again.
    pub(crate) driver_lost_at: Option<f64>,
    /// The stream errors already written to the log (`check_audio_watchdog`).
    pub(crate) stream_error_log: super::StreamErrorLog,
    /// `ui_time` of the last check of the main outputs' links (`check_output_links`, once a
    /// second).
    pub(crate) output_links_checked_at: f64,
    /// The Status bar already said the outputs are disconnected and were not relinked;
    /// cleared once they are linked again.
    pub(crate) output_loss_reported: bool,
    /// Whether `check_output_links` relinks lost outputs itself (`SLIMPHONIC_JACK_AUTO_RECONNECT`,
    /// read once at startup); off, it only reports the loss.
    pub(crate) jack_auto_reconnect: bool,
    /// The output device went away and the watchdog's rebuild found none: the Status bar
    /// said so once, and later retries stay quiet until one opens a device.
    pub(crate) output_device_lost: bool,
    /// What the real-time warnings already told the user this run.
    pub(crate) rt_warnings: app_transport::RtWarningState,
    /// `ui_time` of the last CPU pressure reading handed to the engine
    /// (`push_graph_settings`, once a second).
    pub(crate) cpu_pressure_read_at: std::cell::Cell<f64>,
    /// The most workers a block used lately and when it was seen, so the
    /// Audio popup's "using k of N cores" holds a spike for a moment.
    pub(crate) graph_workers_shown: (usize, std::time::Instant),
    /// The stream and callback priority the per-frame pass last saw
    /// (`AudioEngine::follow_worker_priority`).
    pub(crate) worker_priority_seen: std::cell::Cell<Option<(u64, crate::audio::WorkerPriority)>>,
    /// A Stop already asked the refused workers for real-time again.
    pub(crate) rt_retry_tried: bool,
    /// Ballistics for the top bar's CPU light.
    pub(crate) cpu_load_peak_hold: metering::PeakHold,
    /// Each plugin's CPU load averaged over the last second for the CPU
    /// dropdown, keyed by a stable id; only kept while it is open.
    pub(crate) plugin_cpu_averages: std::collections::HashMap<String, metering::WindowedAverage>,
    /// The engine's whole CPU load, averaged the same way for the dropdown's
    /// title; reset when it closes.
    pub(crate) cpu_total_average: metering::WindowedAverage,
    /// The CPU dropdown's memory row: last reading (MB) and when it was read.
    pub(crate) memory_reading: Option<(Option<f64>, std::time::Instant)>,
    /// How often the GUI draws and how long its worst frame took, per second.
    pub(crate) frame_times: FrameTimes,
    /// Where the current frame's time went, logged when it was slow.
    pub(crate) frame_trace: super::FrameTrace,
    /// Held while the transport plays, a take records or an export runs
    /// (`keep_system_awake`), so the system does not suspend under them.
    pub(crate) keep_awake: crate::platform::suspend::SuspendInhibitor,
}

/// What the GUI's frames did over the last whole second, for the CPU dropdown's "GUI" row.
#[derive(Default)]
pub(crate) struct FrameTimes {
    window_start: f64,
    frames: u32,
    /// The longest gap between two frames and the most CPU time one took, in the window so far.
    worst_gap: f32,
    worst_cpu: f32,
    shown: Option<FrameReport>,
}

/// One second of [`FrameTimes`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FrameReport {
    pub(crate) fps: f32,
    pub(crate) worst_gap_ms: f32,
    pub(crate) worst_cpu_ms: f32,
}

impl FrameTimes {
    /// Counts the frame drawn at `now` (egui's `time`), `gap` seconds after the previous one
    /// (`unstable_dt`) and, when eframe knows it, `cpu` seconds of app work for the previous
    /// frame (`Frame::info().cpu_usage`). Returns the report when this frame closes a second;
    /// the gap that ends a window belongs to that window, so an idle stretch shows in its report.
    pub(crate) fn record(&mut self, now: f64, gap: f32, cpu: Option<f32>) -> Option<FrameReport> {
        self.worst_gap = self.worst_gap.max(gap);
        self.worst_cpu = self.worst_cpu.max(cpu.unwrap_or(0.0));
        let elapsed = now - self.window_start;
        if elapsed < 1.0 {
            self.frames += 1;
            return None;
        }
        let report = FrameReport {
            fps: (self.frames as f64 / elapsed) as f32,
            worst_gap_ms: self.worst_gap * 1000.0,
            worst_cpu_ms: self.worst_cpu * 1000.0,
        };
        *self = Self {
            window_start: now,
            frames: 1,
            shown: Some(report),
            ..Self::default()
        };
        Some(report)
    }

    /// The last whole second; `None` until one has passed.
    pub(crate) fn report(&self) -> Option<FrameReport> {
        self.shown
    }
}

impl PerfReadouts {
    pub(crate) fn new() -> Self {
        Self {
            audio_last_heartbeat: 0,
            audio_last_heartbeat_seen_at: 0.0,
            watchdog_failures: 0,
            driver_resets: Vec::new(),
            driver_lost_at: None,
            stream_error_log: Default::default(),
            output_links_checked_at: f64::NEG_INFINITY,
            output_loss_reported: false,
            jack_auto_reconnect: app_transport::jack_auto_reconnect_for_this_run(),
            output_device_lost: false,
            rt_warnings: Default::default(),
            cpu_pressure_read_at: std::cell::Cell::new(f64::NEG_INFINITY),
            graph_workers_shown: (0, std::time::Instant::now()),
            worker_priority_seen: std::cell::Cell::new(None),
            rt_retry_tried: false,
            cpu_load_peak_hold: metering::PeakHold::new(
                metering::CPU_LOAD_HOLD_SECONDS,
                metering::CPU_LOAD_DECAY_PERCENT_PER_SECOND,
            ),
            plugin_cpu_averages: std::collections::HashMap::new(),
            cpu_total_average: metering::WindowedAverage::new(metering::CPU_AVERAGE_WINDOW_SECONDS),
            memory_reading: None,
            frame_times: FrameTimes::default(),
            frame_trace: Default::default(),
            keep_awake: crate::platform::suspend::SuspendInhibitor::for_this_run(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_frame_readout_reports_fps_and_the_worst_frame() {
        let mut times = FrameTimes::default();
        // Sixty frames over the first second, one of them a 40 ms stall that cost 12 ms of work.
        for i in 0..60 {
            let gap = if i == 30 { 0.040 } else { 0.0165 };
            let cpu = if i == 30 { 0.012 } else { 0.002 };
            let closed = times.record(i as f64 * 0.0165, gap, Some(cpu));
            assert_eq!(closed, None, "inside the first second");
        }
        assert_eq!(times.report(), None, "no whole second yet");
        let closed = times.record(1.0, 0.050, None);
        let report = times.report().expect("a second has passed");
        assert_eq!(closed, Some(report), "the call that closes it returns it");
        assert!((report.fps - 60.0).abs() < 0.5, "{}", report.fps);
        assert!(
            (report.worst_gap_ms - 50.0).abs() < 0.01,
            "the closing gap counts"
        );
        assert!((report.worst_cpu_ms - 12.0).abs() < 0.01);
        // The next second starts afresh but keeps showing the last report.
        times.record(1.5, 0.5, None);
        assert_eq!(times.report(), Some(report));
    }
}
