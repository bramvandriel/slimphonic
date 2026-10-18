//! MIDI recording, GUI side. Today only the hand-over from the audio
//! thread: live events a recordable device produced, dated on the song's
//! timeline as they were delivered (`live_events::CapturedEvent`).

use crate::live_events::CapturedEvent;
use crate::SlimphonicApp;

impl SlimphonicApp {
    #[allow(dead_code)] // called by the recorder (the next unit)
    /// Every event the audio thread captured since the last call, oldest
    /// first.
    pub(crate) fn drain_captured(&mut self) -> Vec<CapturedEvent> {
        let mut out = Vec::new();
        if let Some(audio) = self.audio.as_ref() {
            audio.drain_captured(&mut out);
        }
        out
    }
}
