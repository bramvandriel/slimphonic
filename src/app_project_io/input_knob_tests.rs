use super::*;
use crate::parameters::{self, strip, ParameterId, ParameterOwner};
use crate::InstrumentKind;
use eframe::egui;

/// An empty Instrument track with its input knobs off their defaults,
/// plus a Bus.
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
    assert_eq!(
        strip_indices(bus.id),
        vec![
            strip::VOLUME,
            strip::PAN,
            strip::INPUT_GAIN,
            strip::INPUT_PAN
        ],
        "a Bus has the knobs in the model, drawn or not"
    );
    let gain = parameters::track_input_gain(&app.tracks[synth]);
    assert_eq!(gain.name, "Input gain");
    assert_eq!(gain.get(), 63.0);
    assert_eq!(
        parameters::track_input_pan(&app.tracks[synth]).name,
        "Input pan"
    );
}

/// One track of each kind, all with their input knobs off neutral, a Linked Automation Track
/// and a controller link aimed at the Samples track's Input gain.
fn app_with_every_kind_off_neutral() -> SlimphonicApp {
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    app.add_empty_instrument_track();
    app.add_track(InstrumentKind::Sample);
    app.add_track(InstrumentKind::Recording);
    app.add_track(InstrumentKind::Bus);
    let auto = app.add_automation_track();
    let sample = app.tracks[1].id;
    app.aim_lane(
        auto,
        [ParameterId::PluginParam(
            ParameterOwner::TrackStrip(sample),
            strip::VOLUME,
        )],
    );
    // The Samples track has no input knobs to add: these are as an older or hand-edited file
    // would name them, so they wait.
    let on_samples = |control, name: &str| crate::project::SavedTarget {
        target: crate::project::AutomationTargetData::TrackStrip {
            track_id: sample,
            control,
        },
        name: name.to_string(),
    };
    app.tracks[auto]
        .automation_targets
        .push(crate::AutomationTarget {
            saved: on_samples(parameters::StripControl::InputGain, "Input gain"),
            id: None,
        });
    app.add_link(crate::midi_links::ControllerLink {
        device: crate::midi::DeviceId::new("Pad"),
        channel: 0,
        cc: 7,
        target: ParameterId::PluginParam(ParameterOwner::TrackStrip(sample), strip::INPUT_PAN),
        mode: crate::midi_links::LinkMode::Absolute,
        mode_overridden: false,
        saved: on_samples(parameters::StripControl::InputPan, "Input pan"),
        redetect_after_ns: None,
        active: false,
    });
    for track in &app.tracks[..4] {
        track.track.set_input_gain(63.0);
        track.track.set_input_pan(20.0);
    }
    app
}

fn saved_and_reopened(app: &mut SlimphonicApp) -> SlimphonicApp {
    let dir = std::env::temp_dir().join(format!(
        "slimphonic_hidden_input_knobs_{}_{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    app.save.home = crate::app_state::ProjectHome::Saved(dir.clone());
    app.save_project(crate::app_state::SaveTier::Manual)
        .expect("save");
    let mut fresh = SlimphonicApp::new(egui::Context::default(), None, None);
    fresh.open_project(dir.clone()).expect("open");
    std::fs::remove_dir_all(&dir).ok();
    fresh
}

/// Of these five tracks only the Instrument draws the knobs (an unbound Recording track and a
/// plain Bus do not), and the Samples track has none in the model.
#[test]
fn only_a_samples_track_lists_no_parameters_for_the_input_knobs() {
    let app = app_with_every_kind_off_neutral();
    let shows: Vec<bool> = app.tracks.iter().map(|t| t.shows_input_knobs()).collect();
    assert_eq!(shows, [true, false, false, false, false]);
    let params = parameters::list_parameters(&app.tracks, None);
    let has = |track: usize, index| {
        params.iter().any(|p| {
            p.id == ParameterId::PluginParam(
                ParameterOwner::TrackStrip(app.tracks[track].id),
                index,
            )
        })
    };
    assert!(has(1, strip::VOLUME) && has(1, strip::PAN));
    assert!(!has(1, strip::INPUT_GAIN) && !has(1, strip::INPUT_PAN));
    for track in [0, 2, 3] {
        assert!(has(track, strip::INPUT_GAIN) && has(track, strip::INPUT_PAN));
    }
}

#[test]
fn a_samples_track_with_a_non_neutral_input_knob_loads_neutral() {
    crate::settings::with_temp_config_home(|| {
        let mut app = app_with_every_kind_off_neutral();
        let fresh = saved_and_reopened(&mut app);
        let knobs: Vec<(f32, f32)> = fresh
            .tracks
            .iter()
            .take(4)
            .map(|t| (t.track.input_gain(), t.track.input_pan()))
            .collect();
        assert_eq!(
            knobs,
            [(63.0, 20.0), (100.0, 50.0), (63.0, 20.0), (63.0, 20.0)],
            "only the Samples track loads neutral"
        );
    });
}

/// The load's one status line, which carries every `LoadWarnings` entry.
fn hidden_knob_warnings(app: &SlimphonicApp) -> usize {
    app.status
        .text()
        .unwrap_or_default()
        .matches("is hidden on this kind of track")
        .count()
}

#[test]
fn a_samples_tracks_input_gain_reset_at_load_is_reported_once_for_that_track() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        app.add_track(InstrumentKind::Sample);
        app.tracks[0].track.set_input_gain(60.0);
        let fresh = saved_and_reopened(&mut app);
        assert_eq!(fresh.tracks[0].track.input_gain(), 100.0);
        assert_eq!(hidden_knob_warnings(&fresh), 1);
        let text = fresh.status.text().unwrap_or_default().to_string();
        assert!(text.contains(&fresh.tracks[0].name), "{text}");
        assert!(text.contains("Input gain 60 %"), "{text}");
    });
}

#[test]
fn a_samples_track_with_neutral_input_knobs_loads_silently() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        app.add_track(InstrumentKind::Sample);
        let fresh = saved_and_reopened(&mut app);
        assert_eq!(hidden_knob_warnings(&fresh), 0);
    });
}

/// A Recording track keeps its Input gain through a save and a load, with no warning, and
/// automation on it resolves.
#[test]
fn a_recording_tracks_input_gain_loads_as_saved_and_its_automation_resolves() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let rec = app.add_track(InstrumentKind::Recording);
        let auto = app.add_automation_track();
        app.tracks[rec].track.set_input_gain(60.0);
        let target = ParameterId::PluginParam(
            ParameterOwner::TrackStrip(app.tracks[rec].id),
            strip::INPUT_GAIN,
        );
        app.aim_lane(auto, vec![target]);
        let fresh = saved_and_reopened(&mut app);
        assert_eq!(fresh.tracks[rec].track.input_gain(), 60.0);
        assert_eq!(hidden_knob_warnings(&fresh), 0);
        assert_eq!(fresh.tracks[auto].automation_targets, vec![target]);
    });
}

/// A hardware input Bus keeps the knobs it shows, through a save and a load.
#[test]
fn a_hardware_input_bus_keeps_its_input_knobs_through_a_reload() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let at = app.add_track(InstrumentKind::Bus);
        let id = app.tracks[at].id;
        app.apply_bus_action(
            id,
            crate::ui::bus_window::BusAction::SetKind(Some(
                crate::app_bus_hardware::HardwareKind::Input,
            )),
        );
        app.tracks[at].track.set_input_gain(63.0);
        app.tracks[at].track.set_input_pan(20.0);
        let fresh = saved_and_reopened(&mut app);
        let bus = fresh
            .tracks
            .iter()
            .find(|t| t.kind == TrackKind::Bus)
            .unwrap();
        assert!(bus.shows_input_knobs());
        assert_eq!(
            (bus.track.input_gain(), bus.track.input_pan()),
            (63.0, 20.0)
        );
        assert_eq!(
            hidden_knob_warnings(&fresh),
            0,
            "a shown knob is no warning"
        );
    });
}

/// A Bus that is no hardware audio Input hides the knobs and keeps its values, silently.
#[test]
fn a_bus_that_is_no_hardware_input_loads_with_its_values_and_no_warning() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let at = app.add_track(InstrumentKind::Bus);
        app.tracks[at].track.set_input_gain(63.0);
        app.tracks[at].track.set_input_pan(20.0);
        let fresh = saved_and_reopened(&mut app);
        let bus = &fresh.tracks[at];
        assert!(!bus.shows_input_knobs());
        assert_eq!(
            (bus.track.input_gain(), bus.track.input_pan()),
            (63.0, 20.0)
        );
        assert_eq!(hidden_knob_warnings(&fresh), 0);
    });
}

#[test]
fn automation_and_links_cannot_drive_a_samples_tracks_input_knob() {
    crate::settings::with_temp_config_home(|| {
        let mut app = app_with_every_kind_off_neutral();
        let fresh = saved_and_reopened(&mut app);
        let auto = fresh
            .tracks
            .iter()
            .find(|t| t.kind == TrackKind::Automation)
            .unwrap();
        let sample = fresh.tracks[1].id;
        assert!(
            auto.live_targets().eq([ParameterId::PluginParam(
                ParameterOwner::TrackStrip(sample),
                strip::VOLUME
            )]),
            "the Samples track's Input gain target waits, Volume drives"
        );
        assert_eq!(auto.automation_targets.len(), 2);
        assert!(
            fresh.links.iter().all(|l| !l.active),
            "the link to Input pan drives nothing"
        );
    });
}

#[test]
fn an_automation_target_on_a_buss_input_knob_survives_a_reload() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let bus = app.add_track(InstrumentKind::Bus);
        let auto = app.add_automation_track();
        let target = ParameterId::PluginParam(
            ParameterOwner::TrackStrip(app.tracks[bus].id),
            strip::INPUT_GAIN,
        );
        app.aim_lane(auto, vec![target]);
        // The Bus is no hardware Input: its knobs are not drawn, the target still resolves.
        assert!(!app.tracks[bus].shows_input_knobs());
        let id_listed = |app: &SlimphonicApp| {
            parameters::list_parameters(&app.tracks, None)
                .iter()
                .any(|p| p.id == target && p.name == "Input gain")
        };
        assert!(id_listed(&app));
        let fresh = saved_and_reopened(&mut app);
        assert_eq!(fresh.tracks[auto].automation_targets, vec![target]);
        assert!(id_listed(&fresh));
    });
}
