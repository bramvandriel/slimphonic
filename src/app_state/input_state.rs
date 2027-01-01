//! Which audio backend the inputs were last listed and connected on, so the
//! per-frame pass in `app_inputs.rs` notices a fallback or a retry.

use crate::audio_input::SourceGain;

/// The Level row of one input host that is open: its chart. Only the open host follows it, so
/// two Recording tracks do not fight over it. The Bus window (an editor window, which stays open
/// beside a click in the Tracks pane) and a Recording track's input popup can be open together,
/// so each has its own row (`InputState::level`, `InputState::bus_level`).
pub(crate) struct LevelRow {
    pub(crate) chart: crate::ui::widgets::LoudnessChartState,
    /// The full-scale light's held peak, in the Mixer's ballistics, whatever the chart shows.
    pub(crate) light: crate::metering::PeakHold,
    /// Seconds the light still flickers after the last full-scale reading
    /// (`metering::INPUT_CLIP_LINGER_SECONDS`).
    pub(crate) clip_linger_left: f32,
    /// The track, input and opening the chart shows; a change restarts it.
    pub(crate) key: Option<(u64, Option<crate::InputOrigin>, u64)>,
}

impl LevelRow {
    pub(crate) fn new() -> Self {
        Self {
            // Gain is set by the peak: a new row starts on dB.
            chart: crate::ui::widgets::LoudnessChartState::new(
                crate::ui::widgets::LoudnessMode::Db,
            ),
            light: crate::metering::PeakHold::new(
                crate::metering::VU_HOLD_SECONDS,
                crate::metering::VU_DECAY_DB_PER_SECOND,
            ),
            clip_linger_left: 0.0,
            key: None,
        }
    }
}

pub(crate) struct InputState {
    /// The engine's backend name as `update_recording` last saw it.
    pub(crate) last_backend: String,
    /// `ui_time` of the last look for bound inputs without a live capture
    /// (`app_inputs::revive_dead_inputs`).
    pub(crate) revive_checked_at: f64,
    /// A listing was asked for because a capture is missing; its result decides the reconnects.
    pub(crate) revive_listing: bool,
    /// Tracks whose last connect failed: the retries say nothing more.
    pub(crate) refused: std::collections::HashSet<u64>,
    /// The last known system input gain per source id, `Err` for a source without one.
    pub(crate) gains: std::collections::HashMap<String, Result<SourceGain, String>>,
    /// Gain workers in flight (`app_inputs::spawn_gain_work`).
    pub(crate) gain_work: Vec<crate::one_shot::OneShot<crate::app_inputs::GainOutcome>>,
    /// The Level row of a Recording track's input popup. See [`LevelRow`].
    pub(crate) level: LevelRow,
    /// The Level row of the Bus window.
    pub(crate) bus_level: LevelRow,
    /// A test's stand-in for the engine's input backend (an app without an
    /// engine, or inputs the engine's backend does not carry).
    #[cfg(test)]
    pub(crate) backend_override: Option<std::sync::Arc<dyn crate::audio_input::AudioInputBackend>>,
}

impl InputState {
    pub(crate) fn new(last_backend: String) -> Self {
        Self {
            last_backend,
            revive_checked_at: f64::NEG_INFINITY,
            revive_listing: false,
            refused: Default::default(),
            gains: Default::default(),
            gain_work: Vec::new(),
            level: LevelRow::new(),
            bus_level: LevelRow::new(),
            #[cfg(test)]
            backend_override: None,
        }
    }
}
