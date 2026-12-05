//! What a Reference track offers as an automation or MIDI link target: its output stage is
//! skipped, so its fader and output pan are not on the list.

use super::*;
use crate::{InstrumentKind, SlimphonicApp};

/// A song of one Samples track and one Reference, the Reference's index second.
fn song() -> SlimphonicApp {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    app.add_track(InstrumentKind::Sample);
    app.add_track(InstrumentKind::Reference);
    app
}

fn offered(app: &SlimphonicApp, track: usize, index: usize) -> (bool, bool) {
    let id = ParameterId::PluginParam(ParameterOwner::TrackStrip(app.tracks[track].id), index);
    (
        list_parameters(&app.tracks, None)
            .iter()
            .any(|p| p.id == id),
        control_of(&app.tracks, None, id).is_some(),
    )
}

#[test]
fn a_references_fader_and_output_pan_are_not_offered_as_automation_or_link_targets() {
    let app = song();
    for index in [strip::VOLUME, strip::PAN] {
        assert_eq!(offered(&app, 1, index), (false, false), "knob {index}");
        assert_eq!(
            offered(&app, 0, index),
            (true, true),
            "a song track keeps it"
        );
    }
}

#[test]
fn its_input_gain_and_pan_are() {
    let app = song();
    for index in [strip::INPUT_GAIN, strip::INPUT_PAN] {
        assert_eq!(offered(&app, 1, index), (true, true), "knob {index}");
    }
}
