use crate::manifest::*;
use test_tmp::TestDir;

/// A top layer's sample: nothing "to next".
fn sample(file: &str) -> Sample {
    Sample::new(file.to_string(), 48_000, 1.0, None, None)
}

/// A sample below a layer: a tilt and a coherence to it, and a shelf power.
fn below(file: &str) -> Sample {
    Sample {
        tilt_to_next_db: Some(2.5),
        coherence_to_next: Some(0.4),
        shelf_power: [0.1, 0.05],
        ..sample(file)
    }
}

fn manifest() -> Manifest {
    Manifest {
        version: VERSION,
        name: "grand".to_string(),
        kind: SetKind::Grand,
        sample_rate: 48_000,
        channels: 2,
        codec: "vorbis".to_string(),
        pre_roll_frames: 96,
        layers: vec![
            Layer {
                source_layer: 2,
                level_db: -30.0,
                velocity_centre: 40,
            },
            Layer {
                source_layer: 11,
                level_db: -10.0,
                velocity_centre: 110,
            },
        ],
        roots: vec![
            Root {
                midi: 21,
                cents: 0.0,
                settled: None,
                samples: vec![below("a0_l0.ogg"), sample("a0_l1.ogg")],
            },
            Root {
                midi: 24,
                cents: -3.5,
                settled: None,
                samples: vec![
                    Sample {
                        loop_points: Some(LoopPoints {
                            start: 100,
                            end: 40_000,
                            seam_mismatch: 0.3,
                        }),
                        decay: Some(Decay {
                            a: 0.7,
                            tau1_secs: 0.4,
                            tau2_secs: 3.0,
                            from_strike: false,
                        }),
                        ..below("c1_l0.ogg")
                    },
                    sample("c1_l1.ogg"),
                ],
            },
        ],
        noises: Some(Noises {
            sample_rate: 44_100,
            release: vec![
                ReleaseNoise {
                    midi: 21,
                    sample: noise("rel21.ogg"),
                },
                ReleaseNoise {
                    midi: 24,
                    sample: noise("rel24.ogg"),
                },
            ],
            pedal_down: vec![noise("down1.ogg"), noise("down2.ogg")],
            pedal_up: vec![noise("up1.ogg")],
        }),
    }
}

fn noise(file: &str) -> NoiseSample {
    NoiseSample {
        file: file.to_string(),
        frames: 20_000,
        gain: 0.01,
    }
}

/// Serialises `m`, lets `edit` change the JSON, and reads it back.
fn read_edited(edit: impl FnOnce(&mut serde_json::Value)) -> Result<Manifest, String> {
    let mut v = serde_json::to_value(manifest()).unwrap();
    edit(&mut v);
    Manifest::parse(&v.to_string(), "test/manifest.json")
}

fn fails_naming(edit: impl FnOnce(&mut serde_json::Value), field: &str) {
    let err = read_edited(edit).expect_err("a bad field must fail");
    assert!(err.contains(field), "`{err}` should name `{field}`");
    assert!(
        err.contains("test/manifest.json"),
        "`{err}` should name the file"
    );
}

#[test]
fn a_manifest_written_and_read_back_is_equal() {
    let dir = TestDir::new("piano_manifest");
    let path = dir.join("manifest.json");
    manifest().write(&path).unwrap();
    assert_eq!(Manifest::read(&path).unwrap(), manifest());
}

#[test]
fn a_missing_file_name_fails_naming_the_field_and_the_manifest() {
    fails_naming(
        |v| {
            v["roots"][0]["samples"][1]
                .as_object_mut()
                .unwrap()
                .remove("file");
        },
        "file",
    );
    fails_naming(
        |v| v["roots"][0]["samples"][1]["file"] = "".into(),
        "roots[0].samples[1].file",
    );
}

#[test]
fn a_file_name_that_leaves_the_set_folder_fails() {
    fails_naming(
        |v| v["roots"][1]["samples"][0]["file"] = "../x.ogg".into(),
        "file",
    );
}

#[test]
fn a_negative_loop_point_fails_naming_the_field() {
    fails_naming(
        |v| v["roots"][1]["samples"][0]["loop"]["start"] = (-5).into(),
        "start",
    );
}

#[test]
fn a_loop_past_the_end_of_the_file_fails_naming_the_field() {
    fails_naming(
        |v| v["roots"][1]["samples"][0]["loop"]["end"] = 48_001.into(),
        "loop",
    );
}

#[test]
fn a_loop_that_ends_before_it_starts_fails() {
    fails_naming(
        |v| v["roots"][1]["samples"][0]["loop"]["end"] = 50.into(),
        "loop",
    );
}

#[test]
fn a_zero_sample_rate_fails_naming_the_field() {
    fails_naming(|v| v["sample_rate"] = 0.into(), "sample_rate");
}

#[test]
fn an_unknown_version_fails_naming_the_field() {
    fails_naming(|v| v["version"] = 99.into(), "version");
}

#[test]
fn a_missing_version_fails_naming_the_field() {
    fails_naming(
        |v| {
            v.as_object_mut().unwrap().remove("version");
        },
        "version",
    );
}

#[test]
fn a_non_finite_gain_fails_naming_the_field() {
    // JSON has no NaN: on disk it arrives as null (a type error naming the field) or as an
    // overflowing exponent (not JSON); in memory `write` refuses it.
    fails_naming(
        |v| v["roots"][0]["samples"][0]["gain"] = serde_json::Value::Null,
        "gain",
    );
    let mut m = manifest();
    m.roots[0].samples[0].gain = f32::NAN;
    let dir = TestDir::new("piano_manifest_nan");
    let err = m
        .write(&dir.join("manifest.json"))
        .expect_err("a NaN gain is refused");
    assert!(err.contains("roots[0].samples[0].gain"), "{err}");
    let text =
        serde_json::to_string(&manifest())
            .unwrap()
            .replacen("\"gain\":1.0", "\"gain\":1e999", 1);
    assert!(Manifest::parse(&text, "test/manifest.json").is_err());
}

#[test]
fn a_zero_or_negative_gain_fails() {
    fails_naming(|v| v["roots"][0]["samples"][0]["gain"] = 0.0.into(), "gain");
}

#[test]
fn roots_out_of_order_or_layers_that_do_not_match_fail() {
    fails_naming(|v| v["roots"][1]["midi"] = 20.into(), "midi");
    fails_naming(
        |v| {
            v["roots"][0]["samples"].as_array_mut().unwrap().pop();
        },
        "samples",
    );
    fails_naming(
        |v| v["layers"][1]["velocity_centre"] = 40.into(),
        "velocity_centre",
    );
}

#[test]
fn a_loop_seam_mismatch_that_is_negative_or_missing_fails_naming_the_field() {
    fails_naming(
        |v| v["roots"][1]["samples"][0]["loop"]["seam_mismatch"] = (-0.1).into(),
        "seam_mismatch",
    );
    fails_naming(
        |v| {
            v["roots"][1]["samples"][0]["loop"]
                .as_object_mut()
                .unwrap()
                .remove("seam_mismatch");
        },
        "seam_mismatch",
    );
}

#[test]
fn an_unknown_field_fails_instead_of_being_ignored() {
    fails_naming(
        |v| {
            v["roots"][0]["gane"] = 1.into();
        },
        "gane",
    );
}

#[test]
fn a_decay_with_a_bad_time_constant_fails() {
    fails_naming(
        |v| v["roots"][1]["samples"][0]["decay"]["tau1_secs"] = 0.0.into(),
        "tau1_secs",
    );
}

#[test]
fn a_manifest_without_noises_is_valid_and_reads_back_without() {
    let mut m = manifest();
    m.noises = None;
    let dir = TestDir::new("piano_manifest_no_noises");
    m.write(&dir.join("manifest.json")).unwrap();
    assert_eq!(
        Manifest::read(&dir.join("manifest.json")).unwrap().noises,
        None
    );
}

#[test]
fn a_manifest_that_leaves_the_noises_field_out_fails_naming_it() {
    fails_naming(
        |v| {
            v.as_object_mut().unwrap().remove("noises");
        },
        "noises",
    );
}

#[test]
fn a_noise_with_a_bad_field_fails_naming_the_field() {
    fails_naming(
        |v| v["noises"]["release"][1]["sample"]["gain"] = 0.0.into(),
        "noises.release[1].sample.gain",
    );
    fails_naming(
        |v| v["noises"]["pedal_down"][1]["frames"] = 0.into(),
        "noises.pedal_down[1].frames",
    );
    fails_naming(
        |v| v["noises"]["pedal_up"][0]["file"] = "../up.ogg".into(),
        "noises.pedal_up[0].file",
    );
    fails_naming(
        |v| v["noises"]["sample_rate"] = 0.into(),
        "noises.sample_rate",
    );
    fails_naming(
        |v| v["noises"]["release"][0]["midi"] = 30.into(),
        "noises.release[1].midi",
    );
    fails_naming(
        |v| v["noises"]["release"][0]["sample"]["gane"] = 1.into(),
        "gane",
    );
}

#[test]
fn noises_with_no_sample_at_all_fail() {
    fails_naming(
        |v| {
            v["noises"]["release"] = serde_json::json!([]);
            v["noises"]["pedal_down"] = serde_json::json!([]);
            v["noises"]["pedal_up"] = serde_json::json!([]);
        },
        "noises",
    );
}

#[test]
fn the_balance_fields_are_null_on_the_top_layer_and_numbers_below() {
    fails_naming(
        |v| v["roots"][0]["samples"][1]["tilt_to_next_db"] = 1.0.into(),
        "roots[0].samples[1].tilt_to_next_db",
    );
    fails_naming(
        |v| v["roots"][0]["samples"][1]["coherence_to_next"] = 0.5.into(),
        "roots[0].samples[1].coherence_to_next",
    );
    fails_naming(
        |v| v["roots"][0]["samples"][0]["tilt_to_next_db"] = serde_json::Value::Null,
        "roots[0].samples[0].tilt_to_next_db",
    );
    fails_naming(
        |v| v["roots"][0]["samples"][0]["coherence_to_next"] = serde_json::Value::Null,
        "roots[0].samples[0].coherence_to_next",
    );
}

#[test]
fn a_missing_or_out_of_range_balance_field_fails_naming_it() {
    for field in ["tilt_to_next_db", "coherence_to_next", "shelf_power"] {
        fails_naming(
            |v| {
                v["roots"][0]["samples"][0]
                    .as_object_mut()
                    .unwrap()
                    .remove(field);
            },
            field,
        );
    }
    fails_naming(
        |v| v["roots"][0]["samples"][0]["tilt_to_next_db"] = 24.5.into(),
        "tilt_to_next_db",
    );
    fails_naming(
        |v| v["roots"][0]["samples"][0]["coherence_to_next"] = 1.5.into(),
        "coherence_to_next",
    );
    fails_naming(
        |v| v["roots"][0]["samples"][0]["shelf_power"] = serde_json::json!([0.1, -0.2]),
        "shelf_power",
    );
    fails_naming(
        |v| v["roots"][0]["samples"][0]["shelf_power"] = serde_json::json!([1.5, 0.2]),
        "shelf_power",
    );
}

#[test]
fn a_non_finite_balance_number_is_refused_on_write() {
    let mut m = manifest();
    m.roots[0].samples[0].tilt_to_next_db = Some(f32::NAN);
    let dir = TestDir::new("piano_manifest_nan_tilt");
    let err = m
        .write(&dir.join("manifest.json"))
        .expect_err("a NaN tilt is refused");
    assert!(err.contains("roots[0].samples[0].tilt_to_next_db"), "{err}");
    let mut m = manifest();
    m.roots[0].samples[0].shelf_power = [f32::INFINITY, 0.0];
    assert!(m.write(&dir.join("manifest.json")).is_err());
}

#[test]
fn the_kind_of_a_set_is_written_and_read_back_in_words() {
    for (kind, word) in [
        (SetKind::Electric, "electric"),
        (SetKind::Harpsichord, "harpsichord"),
    ] {
        let mut m = manifest();
        m.kind = kind;
        let json = serde_json::to_value(&m).unwrap();
        assert_eq!(json["kind"], word);
        let back = Manifest::parse(&json.to_string(), "test/manifest.json").unwrap();
        assert_eq!(back.kind, kind);
    }
}

/// The test manifest as a wind set: a settling frame and a loop at 100 on every root.
fn wind() -> Manifest {
    let mut m = manifest();
    m.kind = SetKind::Wind;
    for root in &mut m.roots {
        root.settled = Some(50);
        for s in &mut root.samples {
            s.loop_points = Some(LoopPoints {
                start: 100,
                end: 4_000,
                seam_mismatch: 0.1,
            });
        }
    }
    m
}

#[test]
fn a_wind_set_needs_a_settling_frame_before_its_loop_and_no_other_kind_has_one() {
    let json = serde_json::to_value(wind()).unwrap();
    assert_eq!(json["kind"], "wind");
    let back = Manifest::parse(&json.to_string(), "test/manifest.json").unwrap();
    assert_eq!(back, wind());
    let parse = |edit: &dyn Fn(&mut Manifest)| {
        let mut m = wind();
        edit(&mut m);
        let json = serde_json::to_string(&m).unwrap();
        Manifest::parse(&json, "test/manifest.json")
    };
    for (why, edit) in [
        (
            "missing",
            &(|m: &mut Manifest| m.roots[1].settled = None) as &dyn Fn(&mut Manifest),
        ),
        ("past the loop", &|m| m.roots[0].settled = Some(101)),
        ("on a grand", &|m| m.kind = SetKind::Grand),
    ] {
        let err = parse(edit).expect_err(why);
        assert!(err.contains("settled"), "{why}: {err}");
    }
    let err = parse(&|m| m.roots[0].samples[1].loop_points.as_mut().unwrap().end = 3_000);
    assert!(err.unwrap_err().contains("share one loop"));
    let err = parse(&|m| {
        m.layers.truncate(1);
        m.roots.iter_mut().for_each(|r| r.samples.truncate(1));
    });
    assert!(err.unwrap_err().contains("holds two takes"));
    assert!(serde_json::to_string(&manifest())
        .unwrap()
        .find("settled")
        .is_none());
}

#[test]
fn a_missing_or_unknown_kind_fails_naming_the_field() {
    fails_naming(
        |v| {
            v.as_object_mut().unwrap().remove("kind");
        },
        "kind",
    );
    fails_naming(|v| v["kind"] = "clavichord".into(), "kind");
}
