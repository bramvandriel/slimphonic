//! The tempo row's state: its clip instances and height (saved, undone), whether it is
//! shown (saved, not undone), the clock-follow flag and the compiled map the GUI reads.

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
    /// "Show tempo row": the row is laid out, drawn and takes part in selection, paste and
    /// the eraser. Saved, but not an undo step. A hidden row's clips still play.
    pub(crate) shown: bool,
    /// A MIDI clock or Ableton Link drives the tempo: the row is an input the compile ignores.
    pub(crate) from_outside: bool,
    /// The tempo measured from the followed clock: a live override that never touches the
    /// project's own tempo. `Some` from the first adopted measurement while following (kept
    /// through a lost clock and a stop, so the song plays on at it), `None` once following
    /// ends. Written only by `poll_midi_sync` and `poll_link_sync` (Link: with peers); read through `SlimphonicApp::played_bpm`.
    pub(crate) external_bpm: Option<f32>,
    /// The phase lock's tempo trim as applied to the followed tempo (`1 + trim` times the
    /// measured BPM is what plays); 0 unless a clock is followed and playing.
    pub(crate) follow_trim: f64,
    /// The compile of the inputs fingerprinted by the key (`project_map`), so the many readers
    /// in a frame share one cut.
    pub(crate) compiled: RefCell<Option<(u64, Compiled)>>,
    /// Whether the Status bar already said the cut had to widen its tolerance.
    pub(crate) widening_reported: bool,
    /// The current Tap run (not saved, not an undo step of its own).
    pub(crate) tap: TapRun,
    /// The tempo field was being dragged last frame: it then shows the start tempo, which is
    /// what the edit changes (typing is told apart by the field's own focus).
    pub(crate) field_dragged: bool,
    /// The start-tempo triangle is being dragged.
    pub(crate) triangle_dragging: bool,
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
            shown: false,
            from_outside: false,
            external_bpm: None,
            follow_trim: 0.0,
            compiled: RefCell::new(None),
            widening_reported: false,
            tap: TapRun::default(),
            field_dragged: false,
            triangle_dragging: false,
        }
    }
}
