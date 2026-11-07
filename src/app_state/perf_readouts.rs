//! The performance readouts: the audio watchdog's heartbeat, the real-time warnings, the
//! Audio popup's worker count and the CPU dropdown's averages. Written by the per-frame
//! passes in `app_transport.rs`, `app_plugin_host.rs` and the top bar's CPU light.

use crate::{app_transport, metering};

pub(crate) struct PerfReadouts {
    /// When the status bar last reported a plugin restart
    /// (`app_plugin_host::RESTART_NOTICE_INTERVAL`).
    pub(crate) last_restart_notice: Option<std::time::Instant>,
    /// The watchdog's last heartbeat reading and when it was seen.
    pub(crate) audio_last_heartbeat: u64,
    pub(crate) audio_last_heartbeat_seen_at: f64,
    /// Watchdog rebuilds in a row after which the stream still processed no block: each
    /// doubles the wait before the next (`app_transport::watchdog_wait_secs`).
    pub(crate) watchdog_failures: u32,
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
}

impl PerfReadouts {
    pub(crate) fn new() -> Self {
        Self {
            last_restart_notice: None,
            audio_last_heartbeat: 0,
            audio_last_heartbeat_seen_at: 0.0,
            watchdog_failures: 0,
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
        }
    }
}
