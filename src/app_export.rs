//! Export (`plans/20261017.Export.md`): the session side of an offline
//! render. The engine half is `audio::render`; the dialog comes later.

use crate::SlimphonicApp;

impl SlimphonicApp {
    /// Why Export can't start now, if it can't: a take records (or the
    /// Record button would start one), which a render would cut off.
    // The File menu's Export item (plan unit E5) is the first caller.
    #[allow(dead_code)]
    pub(crate) fn export_blocked_reason(&self) -> Option<&'static str> {
        if self.recording || self.take_running() {
            return Some("Stop recording before exporting.");
        }
        if self.audio.as_ref().is_some_and(|a| a.is_rendering()) {
            return Some("An export is already running.");
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use crate::audio_backend::fake::FakeBackend;
    use crate::SlimphonicApp;

    #[test]
    fn recording_blocks_export() {
        let (backend, _driver) = FakeBackend::new((48_000, 48_000), 0);
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        let mut app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
        assert_eq!(app.export_blocked_reason(), None);
        app.recording = true;
        assert!(app.export_blocked_reason().is_some());
        app.recording = false;
        assert_eq!(app.export_blocked_reason(), None);
    }
}
