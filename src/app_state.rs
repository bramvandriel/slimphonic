//! The `SlimphonicApp` state groups: one struct per concern, so a change to
//! takes or the computer keyboard reads one small file, not the app struct.

mod autosave;
#[cfg(test)]
mod autosave_tests;
mod busy;
mod computer_keys;
mod dialogs;
mod editor_focus;
mod editor_pins;
mod frame_trace;
#[cfg(test)]
mod frame_trace_tests;
mod hardware_buses;
mod id_counters;
mod input_state;
mod link_state;
mod perf_readouts;
mod performed_notes;
mod piano_roll_windows;
mod play_helpers;
mod renames;
mod routing;
#[cfg(test)]
mod routing_tests;
mod sample_files;
mod save_state;
mod sections;
pub(crate) mod session_marker;
mod status_line;
#[cfg(test)]
mod status_line_tests;
mod takes;
mod tempo_row;
mod track_view;
mod tracks_view;
mod tutorial;
mod undo_state;
mod written_files;

#[cfg(test)]
pub(crate) use autosave::{count_state_fetch, state_fetches, LOOKS};
pub(crate) use autosave::{AutosaveState, ChangePair, SaveTier, StateOwner, StatePaths};
pub(crate) use busy::{AfterSave, Busy, BusyJob};
pub(crate) use computer_keys::ComputerKeys;
pub(crate) use dialogs::{Dialogs, TakeOverQuestion};
pub(crate) use editor_focus::EditorFocus;
pub(crate) use editor_pins::EditorPins;
pub(crate) use frame_trace::{
    add_native_gui_time, frame_log_on, log as frame_trace_log, log_slow_job, slow_job_line,
    slow_save_line, FrameTrace, StreamErrorLog, SLOW_SAVE,
};
pub(crate) use hardware_buses::{HardwareBuses, Listening, Measurement, MidiOutRun};
pub(crate) use id_counters::{new_id, new_project_id, random_id};
#[cfg(test)]
pub(crate) use id_counters::{test_ids_made, use_random_ids_on_this_thread};
pub(crate) use input_state::{InputState, LevelRow};
pub(crate) use link_state::{AlignRefs, Launch, LinkState};
pub(crate) use perf_readouts::PerfReadouts;
pub(crate) use performed_notes::PerformedNotes;
#[cfg(test)]
pub(crate) use performed_notes::{PLACEMENT_PERFORMS, PLAYED_VIEW_BUILDS};
pub(crate) use piano_roll_windows::PianoRollWindows;
pub(crate) use play_helpers::PlayHelpers;
pub(crate) use renames::Renames;
#[cfg(test)]
pub(crate) use routing::resolves;
pub(crate) use routing::RoutingView;
pub(crate) use sample_files::SampleFiles;
pub(crate) use save_state::{ProjectHome, SaveFormat, SaveState};
pub(crate) use sections::{SectionName, Sections};
pub(crate) use session_marker::{SessionMarker, SessionMarkerState, Stage, TakeEntry};
pub(crate) use status_line::{Notice, Severity, StatusAction, StatusLine};
pub(crate) use takes::Takes;
pub(crate) use tempo_row::TempoRowState;
pub(crate) use track_view::TrackView;
pub(crate) use tracks_view::{ClipsInFlight, TracksView};
#[cfg(test)]
pub(crate) use tutorial::CameraSystem;
#[cfg(test)]
pub(crate) use tutorial::Fade;
pub(crate) use tutorial::{CameraListing, MicChoice, Tutorial};
pub(crate) use undo_state::{UndoMark, UndoState};
pub(crate) use written_files::WrittenFiles;
