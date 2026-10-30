use super::*;
use crate::app_samples::sample_clip_instance_tests::temp_wav;
use crate::clip_mix::ClipFade;
use eframe::egui;

fn fade(manual_secs: Option<f32>, tension: f32) -> project::ClipFadeData {
    project::ClipFadeData {
        manual_secs,
        shape: project::FadeShapeData::SCurve,
        tension,
    }
}

fn saved_project(name: &str) -> (PathBuf, PathBuf) {
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    let track = app.add_track(crate::InstrumentKind::Sample);
    let wav = temp_wav(name, 44100, 4410);
    app.create_sample_instance(track, &wav, 0.0);
    app.tracks[track].sample_instances[0].fade_in = ClipFade {
        manual_secs: Some(0.125),
        shape: curve::FadeShape::Single,
        tension: -0.5,
    };
    app.tracks[track].sample_instances[0].gain_db = -3.5;
    app.declick_clip_edges = false;
    let dir = std::env::temp_dir().join(format!(
        "slimphonic_clip_fields_{name}_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    app.save_project_as(dir.clone()).expect("save");
    (dir, wav)
}

#[test]
fn fades_gain_and_the_declick_flag_round_trip_through_the_project_file() {
    crate::settings::with_temp_config_home(|| {
        let (dir, wav) = saved_project("round_trip");
        let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
        assert!(reopened.declick_clip_edges, "on by default");
        reopened.open_project(dir.clone()).expect("open");
        let track = reopened
            .tracks
            .iter()
            .find(|t| !t.sample_instances.is_empty())
            .unwrap();
        let inst = &track.sample_instances[0];
        assert_eq!(
            inst.fade_in,
            ClipFade {
                manual_secs: Some(0.125),
                shape: curve::FadeShape::Single,
                tension: -0.5
            }
        );
        assert_eq!(inst.fade_out, ClipFade::default());
        assert_eq!(inst.gain_db, -3.5);
        assert!(!reopened.declick_clip_edges);
        std::fs::remove_dir_all(&dir).ok();
        let _ = std::fs::remove_file(wav);
    });
}

#[test]
fn tempo_and_stretch_round_trip() {
    crate::settings::with_temp_config_home(|| {
        let (dir, wav) = saved_project("stretch_round_trip");
        let path = dir.join("project.json");
        let mut json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        json["sample_library"][0]["tempo_bpm"] = serde_json::json!(100.0);
        let track = json["tracks"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|t| !t["sample_instances"].as_array().unwrap().is_empty())
            .unwrap();
        track["sample_instances"][0]["stretch"] = serde_json::json!({"ratio": 1.5});
        std::fs::write(&path, serde_json::to_string(&json).unwrap()).unwrap();

        let mut opened = SlimphonicApp::new(egui::Context::default(), None, None);
        opened.open_project(dir.clone()).expect("open");
        assert_eq!(opened.sample_library[0].tempo_bpm, Some(100.0));
        let idx = opened
            .tracks
            .iter()
            .position(|t| !t.sample_instances.is_empty())
            .unwrap();
        assert_eq!(
            opened.tracks[idx].sample_instances[0].stretch,
            crate::clip_mix::ClipStretch::Ratio(1.5)
        );
        opened.tracks[idx].sample_instances[0].stretch = crate::clip_mix::ClipStretch::ToTempo;
        opened.save_project_as(dir.clone()).expect("save");
        let mut again = SlimphonicApp::new(egui::Context::default(), None, None);
        again.open_project(dir.clone()).expect("open");
        let idx = again
            .tracks
            .iter()
            .position(|t| !t.sample_instances.is_empty())
            .unwrap();
        assert_eq!(
            again.tracks[idx].sample_instances[0].stretch,
            crate::clip_mix::ClipStretch::ToTempo
        );
        assert_eq!(again.sample_library[0].tempo_bpm, Some(100.0));
        std::fs::remove_dir_all(&dir).ok();
        let _ = std::fs::remove_file(wav);
    });
}

#[test]
fn a_bad_ratio_or_tempo_loads_with_a_line() {
    crate::settings::with_temp_config_home(|| {
        let (dir, wav) = saved_project("bad_stretch");
        let path = dir.join("project.json");
        let mut json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        json["sample_library"][0]["tempo_bpm"] = serde_json::json!(5.0);
        let track = json["tracks"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|t| !t["sample_instances"].as_array().unwrap().is_empty())
            .unwrap();
        track["sample_instances"][0]["stretch"] = serde_json::json!({"ratio": 9.0});
        std::fs::write(&path, serde_json::to_string(&json).unwrap()).unwrap();

        let mut opened = SlimphonicApp::new(egui::Context::default(), None, None);
        opened.open_project(dir.clone()).expect("open");
        assert_eq!(opened.sample_library[0].tempo_bpm, None, "dropped");
        let inst = &opened
            .tracks
            .iter()
            .find(|t| !t.sample_instances.is_empty())
            .unwrap()
            .sample_instances[0];
        assert_eq!(inst.stretch, crate::clip_mix::ClipStretch::Ratio(4.0));
        let msg = opened.status_message.clone().unwrap_or_default();
        assert_eq!(msg.matches("invalid tempo").count(), 1, "got: {msg:?}");
        assert_eq!(msg.matches("stretch ratio").count(), 1, "got: {msg:?}");
        std::fs::remove_dir_all(&dir).ok();
        let _ = std::fs::remove_file(wav);
    });
}

#[test]
fn a_project_without_the_stretch_fields_loads_unstretched() {
    crate::settings::with_temp_config_home(|| {
        let (dir, wav) = saved_project("no_stretch_fields");
        let path = dir.join("project.json");
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            !text.contains("\"stretch\""),
            "an unstretched clip writes no key"
        );
        let mut opened = SlimphonicApp::new(egui::Context::default(), None, None);
        opened.open_project(dir.clone()).expect("open");
        let inst = &opened
            .tracks
            .iter()
            .find(|t| !t.sample_instances.is_empty())
            .unwrap()
            .sample_instances[0];
        assert_eq!(inst.stretch, crate::clip_mix::ClipStretch::Off);
        assert_eq!(opened.status_message.as_deref(), Some("Project ready."));
        std::fs::remove_dir_all(&dir).ok();
        let _ = std::fs::remove_file(wav);
    });
}

#[test]
fn a_hand_edited_invalid_fade_loads_as_the_default_with_one_warning() {
    crate::settings::with_temp_config_home(|| {
        let (dir, wav) = saved_project("invalid_fields");
        let path = dir.join("project.json");
        let mut json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let sample_track = json["tracks"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|t| !t["sample_instances"].as_array().unwrap().is_empty())
            .unwrap();
        let inst = &mut sample_track["sample_instances"][0];
        inst["fade_in"]["tension"] = serde_json::json!(7.0);
        inst["fade_out"]["manual_secs"] = serde_json::json!(-1.0);
        inst["gain_db"] = serde_json::json!(500.0);
        std::fs::write(&path, serde_json::to_string(&json).unwrap()).unwrap();

        let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
        reopened.open_project(dir.clone()).expect("open");
        let inst = &reopened
            .tracks
            .iter()
            .find(|t| !t.sample_instances.is_empty())
            .unwrap()
            .sample_instances[0];
        assert_eq!(inst.fade_in, ClipFade::default());
        assert_eq!(inst.fade_out, ClipFade::default());
        assert_eq!(inst.gain_db, crate::clip_mix::MAX_GAIN_DB, "clamped");
        let msg = reopened.status_message.clone().unwrap_or_default();
        assert_eq!(
            msg.matches("invalid fade or gain").count(),
            1,
            "got: {msg:?}"
        );
        std::fs::remove_dir_all(&dir).ok();
        let _ = std::fs::remove_file(wav);
    });
}

#[test]
fn an_s_curve_fade_with_a_negative_tension_loads_clamped_with_one_warning() {
    crate::settings::with_temp_config_home(|| {
        let (dir, wav) = saved_project("negative_s");
        let path = dir.join("project.json");
        let mut json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let sample_track = json["tracks"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|t| !t["sample_instances"].as_array().unwrap().is_empty())
            .unwrap();
        let inst = &mut sample_track["sample_instances"][0];
        inst["fade_out"]["shape"] = serde_json::json!("s_curve");
        inst["fade_out"]["tension"] = serde_json::json!(-0.6);
        std::fs::write(&path, serde_json::to_string(&json).unwrap()).unwrap();

        let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
        reopened.open_project(dir.clone()).expect("open");
        let inst = &reopened
            .tracks
            .iter()
            .find(|t| !t.sample_instances.is_empty())
            .unwrap()
            .sample_instances[0];
        assert_eq!(inst.fade_out.shape, curve::FadeShape::SCurve);
        assert_eq!(inst.fade_out.tension, 0.0);
        assert_eq!(
            inst.fade_in.tension, -0.5,
            "a Single fade keeps its negative tension"
        );
        let msg = reopened.status_message.clone().unwrap_or_default();
        assert_eq!(
            msg.matches("invalid fade or gain").count(),
            1,
            "got: {msg:?}"
        );
        std::fs::remove_dir_all(&dir).ok();
        let _ = std::fs::remove_file(wav);
    });
}

#[test]
fn an_old_project_s_hidden_sampler_is_ignored_with_one_warning() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        app.add_track(crate::InstrumentKind::Sampler);
        app.add_track(crate::InstrumentKind::Sample);
        app.add_track(crate::InstrumentKind::Recording);
        let dir =
            std::env::temp_dir().join(format!("slimphonic_old_sampler_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        app.save_project_as(dir.clone()).expect("save");
        // An older file: the Sample and Recording tracks carry a Sampler.
        let path = dir.join("project.json");
        let mut json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let tracks = json["tracks"].as_array_mut().unwrap();
        let sampler = tracks[0]["instrument"].clone();
        assert_eq!(sampler["kind"], "Plugin");
        tracks[1]["instrument"] = sampler.clone();
        tracks[2]["instrument"] = sampler;
        std::fs::write(&path, serde_json::to_string(&json).unwrap()).unwrap();

        let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
        reopened.open_project(dir.clone()).expect("open");
        assert!(matches!(reopened.tracks[0].slot, InstrumentSlot::Plugin(_)));
        for idx in [1, 2] {
            assert!(matches!(reopened.tracks[idx].slot, InstrumentSlot::Empty));
            assert!(reopened.tracks[idx].kind.supports_sample_clips());
        }
        let msg = reopened.status_message.clone().unwrap_or_default();
        assert_eq!(msg.matches("hidden Sampler").count(), 1, "got: {msg:?}");
        std::fs::remove_dir_all(&dir).ok();
    });
}

#[test]
fn nan_negative_and_out_of_range_fades_and_gains_are_rejected() {
    assert!(clip_fade_from_data(fade(None, 0.0)).is_some());
    assert!(clip_fade_from_data(fade(Some(0.0), 1.0)).is_some());
    assert!(clip_fade_from_data(fade(Some(f32::NAN), 0.0)).is_none());
    assert!(clip_fade_from_data(fade(Some(f32::INFINITY), 0.0)).is_none());
    assert!(clip_fade_from_data(fade(Some(-0.1), 0.0)).is_none());
    assert!(clip_fade_from_data(fade(None, f32::NAN)).is_none());
    assert!(clip_fade_from_data(fade(None, 1.5)).is_none());
    assert!(clip_fade_from_data(fade(None, -1.5)).is_none());
    assert_eq!(clip_gain_from_data(f32::NAN), None);
    assert_eq!(clip_gain_from_data(f32::NEG_INFINITY), None);
    assert_eq!(clip_gain_from_data(-500.0), Some(-96.0));
    assert_eq!(clip_gain_from_data(100.0), Some(24.0));
    assert_eq!(clip_gain_from_data(-3.0), Some(-3.0));
}
