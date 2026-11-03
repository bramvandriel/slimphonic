//! The tempo row's state: its clip instances and height (saved, undone), whether an empty row
//! is shown (view state, neither), the clock-follow flag and the compiled map the GUI reads.

use crate::automation::tempo::Compiled;
use crate::track_layout::TrackHeight;
use crate::AutomationClipInstance;
use std::cell::RefCell;

pub(crate) struct TempoRowState {
    /// The row's placements of tempo and adjustment clips (library clips in
    /// `SlimphonicApp::automation_library`).
    pub(crate) instances: Vec<AutomationClipInstance>,
    pub(crate) height: TrackHeight,
    /// "Show tempo row" on an empty row: it stays until left empty again. Not saved, not an
    /// undo step.
    pub(crate) show_empty: bool,
    /// A MIDI clock drives the tempo: the row is an input the compile ignores.
    pub(crate) clock_follow: bool,
    /// The compile of the inputs fingerprinted by the key (`song_map`), so the many readers
    /// in a frame share one cut.
    pub(crate) compiled: RefCell<Option<(u64, Compiled)>>,
    /// Whether the Status bar already said the cut had to widen its tolerance.
    pub(crate) widening_reported: bool,
}

impl TempoRowState {
    pub(crate) fn new() -> Self {
        Self {
            instances: Vec::new(),
            height: TrackHeight::STANDARD,
            show_empty: false,
            clock_follow: false,
            compiled: RefCell::new(None),
            widening_reported: false,
        }
    }

    /// The row exists while it holds a clip, or empty after "Show tempo row".
    #[cfg_attr(not(test), allow(dead_code))] // the row's drawing (B2) reads it
    pub(crate) fn visible(&self) -> bool {
        !self.instances.is_empty() || self.show_empty
    }
}
