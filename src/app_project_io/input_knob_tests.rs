use super::*;
use crate::parameters::{self, strip, ParameterId, ParameterOwner};
use crate::InstrumentKind;
use eframe::egui;

/// An empty Instrument track with its input knobs off their defaults,
/// plus a Bus (no input knobs).
fn app_with_input_knobs() -> (SlimphonicApp, usize) {
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    let synth = app.add_empty_instrument_track();
    app.add_track(InstrumentKind::Bus);
    app.tracks[synth].track.set_input_gain(63.0);
    app.tracks[synth].track.set_input_pan(20.0);
    (app, synth)
}

#[test]
fn input_gain_and_pan_round_trip_through_the_project_file() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, synth) = app_with_input_knobs();
        let dir =
            std::env::temp_dir().join(format!("slimphonic_input_knobs_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        app.save.home = crate::app_state::ProjectHome::Saved(dir.clone());
        app.save_project(crate::app_state::SaveTier::Manual)
            .expect("save");
        let file = project::read(&dir).expect("read back");
        assert_eq!(
            (
                file.tracks[synth].input_volume,
                file.tracks[synth].input_pan
            ),
            (63.0, 20.0)
        );

        let mut fresh = SlimphonicApp::new(egui::Context::default(), None, None);
        fresh.open_project(dir.clone()).expect("open");
        assert_eq!(fresh.tracks[synth].track.input_gain(), 63.0);
        assert_eq!(fresh.tracks[synth].track.input_pan(), 20.0);
        std::fs::remove_dir_all(&dir).ok();
    });
}

#[test]
fn undo_restores_input_gain_and_pan() {
    let (mut app, synth) = app_with_input_knobs();
    app.push_app_undo();
    app.tracks[synth].track.set_input_gain(10.0);
    app.tracks[synth].track.set_input_pan(90.0);
    app.undo();
    assert_eq!(app.tracks[synth].track.input_gain(), 63.0);
    assert_eq!(app.tracks[synth].track.input_pan(), 20.0);
}

/// The input knobs are automatable track knobs on the tracks that show
/// them, after Volume and Pan.
#[test]
fn the_input_knobs_are_listed_for_the_tracks_that_show_them() {
    let (app, synth) = app_with_input_knobs();
    let params = parameters::list_parameters(&app.tracks, None);
    let strip_indices = |track_id: u64| -> Vec<usize> {
        params
            .iter()
            .filter_map(|p| match p.id {
                ParameterId::PluginParam(ParameterOwner::TrackStrip(id), index)
                    if id == track_id =>
                {
                    Some(index)
                }
                _ => None,
            })
            .collect()
    };
    assert_eq!(
        strip_indices(app.tracks[synth].id),
        vec![
            strip::VOLUME,
            strip::PAN,
            strip::INPUT_GAIN,
            strip::INPUT_PAN
        ]
    );
    let bus = app
        .tracks
        .iter()
        .find(|t| t.kind == TrackKind::Bus)
        .unwrap();
    assert_eq!(strip_indices(bus.id), vec![strip::VOLUME, strip::PAN]);
    let gain = parameters::track_input_gain(&app.tracks[synth]);
    assert_eq!(gain.name, "Input gain");
    assert_eq!(gain.get(), 63.0);
    assert_eq!(
        parameters::track_input_pan(&app.tracks[synth]).name,
        "Input pan"
    );
}
