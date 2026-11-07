//! Which audio backend the inputs were last listed and connected on, so the
//! per-frame pass in `app_inputs.rs` notices a fallback or a retry.

use crate::audio_input::SourceGain;

/// The Recording dialog's Level row: the chart and what the clip light compares with.
pub(crate) struct LevelRow {
    pub(crate) chart: crate::ui::widgets::LoudnessChartState,
    /// The track and input the chart shows; a change restarts it.
    pub(crate) key: Option<(u64, Option<crate::InputOrigin>)>,
    /// `clipped_blocks()` when the chart restarted or the light was last clicked.
    pub(crate) clip_baseline: u64,
}

impl LevelRow {
    pub(crate) fn new() -> Self {
        Self {
            chart: crate::ui::widgets::LoudnessChartState::new(),
            key: None,
            clip_baseline: 0,
        }
    }
}

pub(crate) struct InputState {
    /// The engine's backend name as `update_recording` last saw it.
    pub(crate) last_backend: String,
    /// The last known system input gain per source id, `Err` for a source without one.
    pub(crate) gains: std::collections::HashMap<String, Result<SourceGain, String>>,
    /// Gain workers in flight (`app_inputs::spawn_gain_work`).
    pub(crate) gain_work: Vec<std::sync::mpsc::Receiver<crate::app_inputs::GainOutcome>>,
    /// See [`LevelRow`].
    pub(crate) level: LevelRow,
    /// A test's stand-in for the engine's input backend (an app without an
    /// engine, or inputs the engine's backend does not carry).
    #[cfg(test)]
    pub(crate) backend_override: Option<std::sync::Arc<dyn crate::audio_input::AudioInputBackend>>,
}

impl InputState {
    pub(crate) fn new(last_backend: String) -> Self {
        Self {
            last_backend,
            gains: Default::default(),
            gain_work: Vec::new(),
            level: LevelRow::new(),
            #[cfg(test)]
            backend_override: None,
        }
    }
}
