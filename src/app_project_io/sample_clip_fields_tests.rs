use super::*;
use crate::app_samples::sample_clip_instance_tests::temp_wav;
use crate::clip_mix::ClipFade;

fn fade(manual_secs: Option<f32>, tension: f32) -> project::ClipFadeData {
    project::ClipFadeData {
        manual_secs,
        curve: Some(tension),
    }
}

/// Edits the saved project's one sample clip placement.
fn edit_sample_instance(dir: &Path, edit: impl FnOnce(&mut serde_json::Value)) {
    let lane = project::pieces::lane_file;
    project::edit_track(dir, 0, lane, |json: &mut serde_json::Value| {
        edit(&mut json["sample_instances"][0])
    });
}

fn set_clip_tempo(dir: &Path, bpm: f64) {
    let clip = project::clip_piece(dir, |b| matches!(b, project::pieces::ClipBody::Sample(_)));
    project::edit_piece(&clip, |json: &mut serde_json::Value| {
        json["body"]["tempo_bpm"] = serde_json::json!(bpm);
    });
}

fn saved_project(name: &str) -> (PathBuf, PathBuf) {
    let mut app = SlimphonicApp::for_test();
    let track = app.add_track(crate::InstrumentKind::Sample);
    let wav = temp_wav(name, 44100, 4410);
    app.create_sample_instance(track, &wav, 0.0);
    app.tracks[track].sample_instances[0].fade_in = ClipFade {
        manual_secs: Some(0.125),
        tension: Some(-0.5),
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
        let mut reopened = SlimphonicApp::for_test();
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
                tension: Some(-0.5),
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
fn the_flag_is_saved_only_when_silent_and_a_file_without_it_plays() {
    crate::settings::with_temp_config_home(|| {
        let (dir, wav) = saved_project("plays_flag");
        let mut saved = None;
        edit_sample_instance(&dir, |inst| saved = Some(inst.get("plays").cloned()));
        assert_eq!(saved, Some(None), "a playing clip writes no flag");
        let mut app = SlimphonicApp::for_test();
        app.open_project(dir.clone()).expect("open");
        assert!(app.tracks[0].sample_instances[0].plays);
        app.tracks[0].sample_instances[0].plays = false;
        app.save_project_as(dir.clone()).expect("save");
        edit_sample_instance(&dir, |inst| saved = Some(inst.get("plays").cloned()));
        assert_eq!(saved, Some(Some(serde_json::json!(false))));
        app.open_project(dir.clone()).expect("open");
        assert!(!app.tracks[0].sample_instances[0].plays);
        std::fs::remove_dir_all(&dir).ok();
        let _ = std::fs::remove_file(wav);
    });
}

#[test]
fn a_reversed_clip_is_kept_and_one_of_a_long_sample_loads_forward_with_one_warning() {
    crate::settings::with_temp_config_home(|| {
        for (secs, stays) in [(59.0, true), (61.0, false)] {
            let (dir, wav) = saved_project("reversed");
            let mut unset = None;
            edit_sample_instance(&dir, |inst| {
                unset = Some(inst.get("reversed").is_none());
                inst["reversed"] = serde_json::json!(true);
                inst["placement"]["trim_start"] = serde_json::json!(10.0);
                inst["placement"]["length"] = serde_json::json!(20.0);
            });
            assert_eq!(unset, Some(true), "a forward clip writes no flag");
            let clip =
                project::clip_piece(&dir, |b| matches!(b, project::pieces::ClipBody::Sample(_)));
            project::edit_piece(&clip, |json: &mut serde_json::Value| {
                json["body"]["natural_length_secs"] = serde_json::json!(secs);
            });
            // The first open's save writes the flag as it was loaded.
            for warnings in [usize::from(!stays), 0] {
                let mut app = SlimphonicApp::for_test();
                app.open_project(dir.clone()).expect("open");
                let inst = &app.tracks[0].sample_instances[0];
                // 61 s is 122 beats: forward, the same part starts at 122 - 10 - 20.
                let trim = if stays { 10.0 } else { 92.0 };
                assert_eq!((inst.reversed, inst.trim_start), (stays, trim), "{secs} s");
                let msg = app.status.text().unwrap_or_default().to_string();
                let said = msg.matches("Reverse works on samples shorter than one minute.");
                assert_eq!(said.count(), warnings, "{secs} s: {msg:?}");
                app.save_project_as(dir.clone()).expect("save");
            }
            std::fs::remove_dir_all(&dir).ok();
            let _ = std::fs::remove_file(wav);
        }
    });
}

#[test]
fn a_sample_just_under_a_minute_keeps_its_reverse_through_the_overview_and_a_reopen() {
    crate::settings::with_temp_config_home(|| {
        let dir = test_tmp::TestDir::new("just_under_a_minute");
        let wav = temp_wav("just_under_a_minute", 8_000, 479_984); // 59.998 s
        let mut app = SlimphonicApp::for_test();
        let track = app.add_track(crate::InstrumentKind::Sample);
        app.create_sample_instance(track, &wav, 0.0);
        app.tracks[track].sample_instances[0].reversed = true;
        let start = std::time::Instant::now();
        while app.sample_library[0].overview.is_none() && start.elapsed().as_secs() < 60 {
            std::thread::sleep(std::time::Duration::from_millis(1));
            app.poll_waveform_overviews();
        }
        let secs = app.sample_library[0].natural_length_secs;
        assert_eq!(secs, 60.0, "the overview rounds the length up");
        assert!(app.tracks[track].sample_instances[0].reversed, "overview");
        app.save_project_as(dir.path().to_path_buf()).expect("save");
        app.open_project(dir.path().to_path_buf()).expect("open");
        assert!(app.tracks[0].sample_instances[0].reversed, "reopen");
        let _ = std::fs::remove_file(wav);
    });
}

#[test]
fn tempo_and_stretch_round_trip() {
    crate::settings::with_temp_config_home(|| {
        let (dir, wav) = saved_project("stretch_round_trip");
        set_clip_tempo(&dir, 100.0);
        edit_sample_instance(&dir, |inst| {
            inst["stretch"] = serde_json::json!({"ratio": 1.5})
        });

        let mut opened = SlimphonicApp::for_test();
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
        let mut again = SlimphonicApp::for_test();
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
        // Kept to the song's tempo, whatever the file says or leaves out.
        assert!(again.tracks[idx].sample_instances[0].edits.keep_length);
        assert_eq!(again.sample_library[0].tempo_bpm, Some(100.0));
        std::fs::remove_dir_all(&dir).ok();
        let _ = std::fs::remove_file(wav);
    });
}

#[test]
fn a_bad_ratio_or_tempo_loads_with_a_line() {
    crate::settings::with_temp_config_home(|| {
        let (dir, wav) = saved_project("bad_stretch");
        set_clip_tempo(&dir, 5.0);
        edit_sample_instance(&dir, |inst| {
            inst["stretch"] = serde_json::json!({"ratio": 99.0})
        });

        let mut opened = SlimphonicApp::for_test();
        opened.open_project(dir.clone()).expect("open");
        assert_eq!(opened.sample_library[0].tempo_bpm, None, "dropped");
        let inst = &opened
            .tracks
            .iter()
            .find(|t| !t.sample_instances.is_empty())
            .unwrap()
            .sample_instances[0];
        assert_eq!(inst.stretch, crate::clip_mix::ClipStretch::Ratio(8.0));
        let msg = opened.status.text().unwrap_or_default().to_string();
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
        let text = crate::project::saved_text(&dir);
        assert!(
            !text.contains("\"stretch\""),
            "an unstretched clip writes no key"
        );
        let mut opened = SlimphonicApp::for_test();
        opened.open_project(dir.clone()).expect("open");
        let inst = &opened
            .tracks
            .iter()
            .find(|t| !t.sample_instances.is_empty())
            .unwrap()
            .sample_instances[0];
        assert_eq!(inst.stretch, crate::clip_mix::ClipStretch::Off);
        assert_eq!(opened.status.text(), Some("Project ready."));
        std::fs::remove_dir_all(&dir).ok();
        let _ = std::fs::remove_file(wav);
    });
}

#[test]
fn a_hand_edited_invalid_fade_loads_as_the_default_with_one_warning() {
    crate::settings::with_temp_config_home(|| {
        let (dir, wav) = saved_project("invalid_fields");
        edit_sample_instance(&dir, |inst| {
            inst["fade_in"]["curve"] = serde_json::json!(7.0);
            inst["fade_out"]["manual_secs"] = serde_json::json!(-1.0);
            inst["gain_db"] = serde_json::json!(500.0);
        });

        let mut reopened = SlimphonicApp::for_test();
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
        let msg = reopened.status.text().unwrap_or_default().to_string();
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
fn a_clips_sound_settings_are_saved_and_a_bad_one_loads_as_its_default_with_one_warning() {
    use serde_json::json;
    let mut keys = vec!["swap_stereo", "remove_dc", "normalize"];
    keys.extend(["tune_cents", "keep_length", "keep_onsets"]);
    let on = json!(true);
    let off = json!(false);
    let good = [&on, &on, &json!("rms"), &json!(-730), &on, &off].map(Clone::clone);
    // Which is bad or at its default in the file (6: none), and how; the others are kept.
    let cases = [
        (6, json!(0)),
        (0, json!("yes")),
        (1, json!(1)),
        (2, json!("loud")),
        (2, json!(3)),
        (3, json!(9999)),
        (3, json!("high")),
        (4, json!("no")),
        // Keep length's default: no warning, and not written again.
        (4, off.clone()),
        (5, json!("no")),
    ];
    crate::settings::with_temp_config_home(|| {
        for (bad, value) in cases {
            let (dir, wav) = saved_project("sound");
            edit_sample_instance(&dir, |inst| {
                for (i, (key, saved)) in keys.iter().zip(&good).enumerate() {
                    assert!(inst.get(key).is_none(), "{key}: a default is not written");
                    inst[key] = if i == bad { &value } else { saved }.clone();
                }
            });
            let mut app = SlimphonicApp::for_test();
            app.open_project(dir.clone()).expect("open");
            let msg = app.status.text().unwrap_or_default().to_string();
            let sound = "Normalize, Swap L/R, Remove DC, Keep length or Keep onsets, which was \
                         replaced by the default";
            let tune = "1 sample clip(s) had a Tune outside -2500..=2500 cents, which was clamped \
                        or reset";
            let said = [sound, tune].map(|line| msg.matches(line).count());
            let of_tune = usize::from(bad == 3);
            let warned = usize::from(bad < 6 && value != off);
            assert_eq!(said, [warned - of_tune, of_tune], "{value}");
            app.save_project_as(dir.clone()).expect("save");
            let limited = (value == json!(9999)).then(|| json!(2500));
            edit_sample_instance(&dir, |inst| {
                for (i, (key, saved)) in keys.iter().zip(&good).enumerate() {
                    let kept = if i == bad {
                        &limited
                    } else {
                        &Some(saved.clone())
                    };
                    assert_eq!(inst.get(key), kept.as_ref(), "{value}");
                }
            });
            std::fs::remove_dir_all(&dir).ok();
            let _ = std::fs::remove_file(wav);
        }
    });
}

/// A fade written before the one-curve fades (its `shape` and `tension`) loads with
/// the automatic curve: those keys are not read, the length is kept, nothing is reported.
#[test]
fn a_fade_from_before_the_one_curve_loads_with_the_automatic_curve() {
    crate::settings::with_temp_config_home(|| {
        let (dir, wav) = saved_project("old_fade_keys");
        edit_sample_instance(&dir, |inst| {
            inst["fade_in"] =
                serde_json::json!({"manual_secs": 0.25, "shape": "single", "tension": -0.6});
        });

        let mut reopened = SlimphonicApp::for_test();
        reopened.open_project(dir.clone()).expect("open");
        let inst = &reopened
            .tracks
            .iter()
            .find(|t| !t.sample_instances.is_empty())
            .unwrap()
            .sample_instances[0];
        assert_eq!(
            inst.fade_in,
            ClipFade {
                manual_secs: Some(0.25),
                tension: None
            }
        );
        let msg = reopened.status.text().unwrap_or_default().to_string();
        assert!(!msg.contains("invalid fade"), "got: {msg:?}");
        std::fs::remove_dir_all(&dir).ok();
        let _ = std::fs::remove_file(wav);
    });
}

#[test]
fn an_old_project_s_hidden_sampler_is_ignored_with_one_warning() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::for_test();
        app.add_track(crate::InstrumentKind::Sampler);
        app.add_track(crate::InstrumentKind::Sample);
        app.add_track(crate::InstrumentKind::Recording);
        let dir =
            std::env::temp_dir().join(format!("slimphonic_old_sampler_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        app.save_project_as(dir.clone()).expect("save");
        // An older file: the Sample and Recording tracks carry a Sampler.
        let sound = project::pieces::sound_file;
        let mut sampler = serde_json::Value::Null;
        project::edit_track(&dir, 0, sound, |json: &mut serde_json::Value| {
            sampler = json["instrument"].clone();
        });
        assert_eq!(sampler["kind"], "Plugin");
        for index in [1, 2] {
            let sampler = sampler.clone();
            project::edit_track(&dir, index, sound, |json: &mut serde_json::Value| {
                json["instrument"] = sampler;
            });
        }

        let mut reopened = SlimphonicApp::for_test();
        reopened.open_project(dir.clone()).expect("open");
        assert!(matches!(reopened.tracks[0].slot, InstrumentSlot::Plugin(_)));
        for idx in [1, 2] {
            assert!(matches!(reopened.tracks[idx].slot, InstrumentSlot::Empty));
            assert!(reopened.tracks[idx].kind.supports_sample_clips());
        }
        let msg = reopened.status.text().unwrap_or_default().to_string();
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
