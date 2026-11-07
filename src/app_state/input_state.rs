//! Which audio backend the inputs were last listed and connected on, so the
//! per-frame pass in `app_inputs.rs` notices a fallback or a retry.

pub(crate) struct InputState {
    /// The engine's backend name as `update_recording` last saw it.
    pub(crate) last_backend: String,
    /// A test's stand-in for the engine's input backend (an app without an
    /// engine, or inputs the engine's backend does not carry).
    #[cfg(test)]
    pub(crate) backend_override: Option<std::sync::Arc<dyn crate::audio_input::AudioInputBackend>>,
}

impl InputState {
    pub(crate) fn new(last_backend: String) -> Self {
        Self {
            last_backend,
            #[cfg(test)]
            backend_override: None,
        }
    }
}
