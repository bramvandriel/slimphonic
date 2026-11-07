use super::*;
use crate::{ArmState, AudioInputBinding, InstrumentKind};

/// The bug: arming a track normally also selects it (the input
/// dialog only opens once selected), so a row-paint that let
/// "selected" override "armed and pulsing" made the pulse invisible
/// on exactly the track a user just armed. `armed_not_recording`
/// (the condition `update`'s row loop gates the pulse on) must stay
/// true regardless of selection.
#[test]
fn armed_audio_track_still_pulses() {
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx, None, None);
    let idx = app.add_track(InstrumentKind::Recording);
    app.tracks[idx].audio_input = Some(AudioInputBinding {
        origin: crate::InputOrigin::Device {
            source_id: "s".to_string(),
            source_channels: 2,
            source_name: None,
        },
        channels: crate::audio_input::InputChannels::Stereo(0, 1),
        display_name: "Test".to_string(),
        arm: ArmState::ArmedForPlay,
    });
    app.select_track(idx);

    let track = &app.tracks[idx];
    let armed_not_recording = row::audio_will_record(track, &app.takes.active_takes);
    assert!(app.focus_track_idx() == Some(idx));
    assert!(
        armed_not_recording,
        "an armed, non-recording track must still pulse even while selected"
    );
}
