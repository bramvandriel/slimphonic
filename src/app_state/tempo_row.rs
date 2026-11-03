//! The tempo row's state: its clip instances and height (saved, undone), whether an empty row
//! is shown (view state, neither), the clock-follow flag and the compiled map the GUI reads.

use crate::automation::tempo::Compiled;
use crate::tempo_tap::TapClock;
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
    /// The current Tap run (not saved, not an undo step of its own).
    pub(crate) tap: TapRun,
    /// The tempo field was being dragged or typed in last frame: it then shows the start
    /// tempo, which is what the edit changes.
    pub(crate) field_editing: bool,
    /// The start-tempo triangle is being dragged.
    pub(crate) triangle_dragging: bool,
    /// A drag of a row clip that sits in a selection of several: the set it moves in time.
    pub(crate) set_drag: RowSetDrag,
}

/// What a body drag on a row clip does to the selection around it, set at its press.
#[derive(Clone, Debug, Default)]
pub(crate) enum RowSetDrag {
    /// The pressed clip is alone: only it moves.
    #[default]
    Alone,
    /// A set member sits on a frozen track: nothing moves.
    Refused,
    Moving(crate::app_clips::SetDragPlan),
}

/// A Tap run in the session: the taps, and the one undo step and restretch question it owns.
#[derive(Default)]
pub(crate) struct TapRun {
    pub(crate) clock: TapClock,
    /// The run has set the tempo and its undo step is open.
    pub(crate) step_open: bool,
    /// The start tempo before the run, for the restretch question at its end.
    pub(crate) from: Option<f32>,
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
            tap: TapRun::default(),
            field_editing: false,
            triangle_dragging: false,
            set_drag: RowSetDrag::Alone,
        }
    }

    /// The row exists while it holds a clip, or empty after "Show tempo row".
    pub(crate) fn visible(&self) -> bool {
        !self.instances.is_empty() || self.show_empty
    }
}
