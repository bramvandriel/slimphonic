use crate::cli::Args;
use crate::cut::Length;
use crate::encode::Codec;
use crate::set::build;
use piano_core::manifest::Manifest;
use test_tmp::TestDir;

const RATE: u32 = 16_000;

/// The velocity range of each of the synthetic source's six layers.
const RANGES: [(u8, u8); 6] = [(1, 20), (21, 40), (41, 60), (61, 85), (86, 105), (106, 127)];
/// The author's equalising gain per layer (the same for both roots).
const FACTORS: [f32; 6] = [12.0, 9.0, 6.0, 3.0, 1.0, -1.0];

/// A synthetic source of two roots and six layers, each louder than the one before, named as
/// the real one is.
fn source(dir: &TestDir) -> std::path::PathBuf {
    source_with(dir, |layer| 0.05 * layer as f32)
}

/// The same source with `amp(layer)` (1-based) as each layer's amplitude, an SFZ giving the
/// layers their ranges and a table of equalising gains.
fn source_with(dir: &TestDir, amp: impl Fn(u32) -> f32) -> std::path::PathBuf {
    source_with_floor(dir, amp, |_| 0.0)
}

/// `source_with` plus a steady noise of amplitude `floor(layer)` under every note, which a
/// quiet layer's tail keeps after its tone has died away.
fn source_with_floor(
    dir: &TestDir,
    amp: impl Fn(u32) -> f32,
    floor: impl Fn(u32) -> f32,
) -> std::path::PathBuf {
    let src = dir.join("AccurateSalamander");
    let notes = src.join("48khz24bit");
    std::fs::create_dir_all(&notes).unwrap();
    for (midi, note, freq) in [(21, "A0", 27.5f32), (24, "C1", 32.7)] {
        for layer in 1..=6 {
            let (amp, floor) = (amp(layer), floor(layer));
            let mut seed = 12345u32;
            let samples: Vec<f32> = (0..RATE as usize * 2)
                .flat_map(|i| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let noise = floor * ((seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5);
                    let t = i as f32 / RATE as f32;
                    let env = if i < 800 {
                        0.0
                    } else {
                        (-(t - 0.05) * 2.0).exp()
                    };
                    let v = amp * env * (2.0 * std::f32::consts::PI * freq * 8.0 * t).cos()
                        + if i < 800 { 0.0 } else { noise };
                    [v, v]
                })
                .collect();
            let path = notes.join(format!("{midi:03}_{note}v{layer:02}.wav"));
            wav_writer::write_wav_f32(&path, 2, RATE, &samples).unwrap();
        }
    }
    let mut sfz = String::from("<group> volume=0\n");
    let mut factors = String::from("#Key Volume(db)\nOFFSET   0.0\n");
    for (midi, note) in [(21, "A0"), (24, "C1")] {
        factors += &format!("{midi:03}_{note}");
        for (layer, (lo, hi)) in RANGES.iter().enumerate() {
            sfz += &format!(
                "<region> sample=..\\48khz24bit\\{midi:03}_{note}v{:02}.wav lokey={midi} \
                 hikey={midi} lovel={lo} hivel={hi} pitch_keycenter={midi}\n",
                layer + 1
            );
            factors += &format!(" {:+.2}", FACTORS[layer]);
        }
        factors += "\n";
    }
    let sfz_dir = src.join("sfz_daw");
    std::fs::create_dir_all(&sfz_dir).unwrap();
    std::fs::write(
        sfz_dir.join("Accurate-SalamanderGrandPiano_flat.Recommended.sfz"),
        sfz,
    )
    .unwrap();
    std::fs::create_dir_all(src.join("src")).unwrap();
    std::fs::write(src.join("src/vol_factor.txt"), factors).unwrap();
    std::fs::write(notes.join("rel1.wav"), "not a note").unwrap();
    std::fs::write(src.join("notes.txt"), "not audio").unwrap();
    src
}

fn args(source: std::path::PathBuf, out: std::path::PathBuf, layers: usize) -> Args {
    Args {
        source,
        out,
        layers: Some(layers),
        length: Some(Length::Short),
        codec: Codec::Wav,
        root_step: None,
        borrow_noises: None,
        noise_source: None,
        allow_in_repo: false,
    }
}

#[test]
fn a_built_set_has_the_chosen_layers_and_files_its_manifest_names() {
    let dir = TestDir::new("piano_set");
    let src = source(&dir);
    let before = std::fs::read_dir(src.join("48khz24bit")).unwrap().count();
    let out = dir.join("out");
    let (manifest, _) = build(&args(src.clone(), out.clone(), 3)).unwrap();
    assert_eq!(
        manifest,
        Manifest::read(&out.join("manifest.json")).unwrap()
    );
    assert_eq!(manifest.kind, piano_core::manifest::SetKind::Grand);
    assert_eq!(manifest.layers.len(), 3);
    assert_eq!(
        manifest.roots.iter().map(|r| r.midi).collect::<Vec<_>>(),
        vec![21, 24]
    );
    // Softest and hardest of the six are always kept; the middle one holds velocity 68.
    let kept: Vec<u32> = manifest.layers.iter().map(|l| l.source_layer).collect();
    assert_eq!(kept, vec![0, 3, 5]);
    assert_eq!(
        manifest
            .layers
            .iter()
            .map(|l| l.velocity_centre)
            .collect::<Vec<_>>(),
        vec![11, 73, 117]
    );
    for sample in manifest.roots.iter().flat_map(|r| &r.samples) {
        let d = audio_decode::decode_mono_or_stereo(&out.join(&sample.file)).unwrap();
        assert_eq!(d.samples.len() as u64 / 2, sample.frames, "{}", sample.file);
    }
    assert_eq!(
        std::fs::read_dir(src.join("48khz24bit")).unwrap().count(),
        before,
        "the source is read-only"
    );
}

#[test]
fn a_built_set_carries_the_measured_balance_of_its_layers() {
    let dir = TestDir::new("piano_set_balance");
    let out = dir.join("out");
    let (manifest, _) = build(&args(source(&dir), out.clone(), 3)).unwrap();
    for root in &manifest.roots {
        let top = root.samples.len() - 1;
        for (l, s) in root.samples.iter().enumerate() {
            assert_eq!(s.tilt_to_next_db.is_some(), l < top, "tilt, layer {l}");
            assert_eq!(
                s.coherence_to_next.is_some(),
                l < top,
                "coherence, layer {l}"
            );
            assert!(s.shelf_power[1] > 0.0, "a tone has power above the corner");
        }
        assert!(root.samples[0].coherence_to_next.unwrap().abs() <= 1.0);
    }
    // The numbers are the ones the loaded set measures: the top layer keeps its gain (trim 1).
    let set = piano_core::SoundSet::load(&out).unwrap();
    for root in piano_core::balance::measure(&set) {
        assert_eq!(root.last().unwrap().trim, 1.0);
    }
}

#[test]
fn a_source_folder_the_catalogue_does_not_know_is_refused_naming_it() {
    let dir = TestDir::new("piano_set_unknown");
    let src = dir.join("Mystery");
    std::fs::create_dir(&src).unwrap();
    let err = build(&args(src, dir.join("out"), 3)).unwrap_err();
    assert!(
        err.contains("Mystery") && err.contains("sources.json"),
        "{err}"
    );
}

#[test]
fn a_source_is_known_by_its_parent_folder_and_its_own_so_two_sus_folders_do_not_collide() {
    let dir = TestDir::new("piano_set_path_identity");
    for (path, known) in [
        ("Oboe/Sus", true),
        ("Other/Sus", false),
        ("Trumpet/sus", true),
        ("Other/sus", false),
    ] {
        let src = dir.join(path);
        std::fs::create_dir_all(&src).unwrap();
        let err = build(&args(src, dir.join("out"), 3)).unwrap_err();
        assert_eq!(err.contains("not in sources.json"), !known, "{path}: {err}");
    }
}

fn peak(file: &std::path::Path) -> f32 {
    let d = audio_decode::decode_mono_or_stereo(file).unwrap();
    d.samples.iter().fold(0.0f32, |m, s| m.max(s.abs()))
}

#[test]
fn every_built_file_peaks_at_minus_one_dbfs_with_the_removed_gain_in_the_manifest() {
    let dir = TestDir::new("piano_set_gain");
    let out = dir.join("out");
    let (manifest, _) = build(&args(source(&dir), out.clone(), 3)).unwrap();
    for sample in manifest.roots.iter().flat_map(|r| &r.samples) {
        let db = decibel::gain_to_db(peak(&out.join(&sample.file)));
        // 24-bit WAV: the file's own rounding is far below the tolerance.
        assert!((db + 1.0).abs() < 0.05, "{} peaks at {db} dB", sample.file);
        assert!(sample.gain.is_finite() && sample.gain > 0.01);
    }
}

#[test]
fn a_tone_note_gets_a_loop_inside_its_file_and_a_decay() {
    let dir = TestDir::new("piano_set_loop");
    let (manifest, log) = build(&args(source(&dir), dir.join("out"), 3)).unwrap();
    assert!(log.iter().all(|l| !l.contains("loop")), "{log:?}");
    for sample in manifest.roots.iter().flat_map(|r| &r.samples) {
        let lp = sample.loop_points.expect("a loop");
        assert_eq!(lp.end, sample.frames, "the file ends where the loop does");
        assert!(sample.decay.is_some());
    }
}

#[test]
fn a_noisy_note_is_built_without_a_loop_and_reported_by_name() {
    let dir = TestDir::new("piano_set_noisy");
    let src = source(&dir);
    let mut s = 7u32;
    let noise: Vec<f32> = (0..RATE as usize * 4)
        .flat_map(|i| {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            let v = if i < 800 {
                0.0
            } else {
                1.0 * (s as f32 / u32::MAX as f32 - 0.5)
            };
            [v, v]
        })
        .collect();
    wav_writer::write_wav_f32(&src.join("48khz24bit/024_C1v06.wav"), 2, RATE, &noise).unwrap();
    let out = dir.join("out");
    let (manifest, log) = build(&args(src, out.clone(), 3)).unwrap();
    let root = manifest.roots.iter().find(|r| r.midi == 24).unwrap();
    assert!(
        root.samples[2].loop_points.is_none(),
        "{log:?} {:?}",
        manifest.layers
    );
    assert!(root.samples[0].loop_points.is_some());
    assert!(
        log.iter()
            .any(|l| l.contains("024_C1v06.wav") && l.contains("noisy")),
        "{log:?}"
    );
    Manifest::read(&out.join("manifest.json")).unwrap();
}

#[test]
fn a_vorbis_set_decodes_back_to_the_frames_its_manifest_names() {
    let dir = TestDir::new("piano_set_vorbis");
    let mut a = args(source(&dir), dir.join("out"), 3);
    a.codec = Codec::Vorbis(0.6);
    let (manifest, _) = build(&a).unwrap();
    for sample in manifest.roots.iter().flat_map(|r| &r.samples) {
        let d = audio_decode::decode_mono_or_stereo(&a.out.join(&sample.file)).unwrap();
        assert_eq!(d.samples.len() as u64 / 2, sample.frames, "{}", sample.file);
    }
}

#[test]
fn a_file_declaring_another_rate_is_resampled_to_the_sources_rate_keeping_its_pitch() {
    let dir = TestDir::new("piano_set_rate");
    let note = crate::select::SourceNote {
        midi: 69,
        layer: 0,
        path: dir.join("069_A4v01.wav"),
    };
    let tone: Vec<f32> = (0..24_000)
        .flat_map(|i| {
            let v = 0.5 * (std::f32::consts::TAU * 440.0 * i as f32 / 24_000.0).sin();
            [v, v]
        })
        .collect();
    wav_writer::write_wav_f32(&note.path, 2, 24_000, &tone).unwrap();
    let d = crate::set::decode(&note, Some(48_000)).unwrap();
    assert_eq!((d.sample_rate, d.samples.len() / 2), (48_000, 48_000));
    let mono = onsets::mono_of(&d.samples, 2);
    let cents = pitch_detect::detect_root(&mono, 48_000).unwrap();
    assert_eq!(cents.note, 69);
    assert!(cents.cents.abs() < 2.0, "{cents:?}");
}

#[test]
fn layers_of_equal_recorded_level_are_chosen_by_velocity_as_before() {
    let dir = TestDir::new("piano_set_equal");
    let (manifest, _) = build(&args(source_with(&dir, |_| 0.2), dir.join("out"), 3)).unwrap();
    let kept: Vec<u32> = manifest.layers.iter().map(|l| l.source_layer).collect();
    assert_eq!(kept, vec![0, 3, 5]);
}

#[test]
fn a_layers_level_is_its_measured_level_less_the_authors_equalising_gain() {
    let dir = TestDir::new("piano_set_level");
    // Equal files: the true level of a layer is the common level minus its own factor.
    let (manifest, _) = build(&args(source_with(&dir, |_| 0.2), dir.join("out"), 3)).unwrap();
    let (soft, hard) = (&manifest.layers[0], &manifest.layers[2]);
    let expected = FACTORS[0] - FACTORS[5];
    assert!(
        (hard.level_db - soft.level_db - expected).abs() < 0.1,
        "{} {}",
        soft.level_db,
        hard.level_db
    );
}

#[test]
fn a_source_whose_sfz_is_missing_fails_naming_it() {
    let dir = TestDir::new("piano_set_nosfz");
    let src = source(&dir);
    std::fs::remove_dir_all(src.join("sfz_daw")).unwrap();
    let err = build(&args(src, dir.join("out"), 3)).unwrap_err();
    assert!(err.contains("Recommended.sfz"), "{err}");
}

#[test]
fn an_sfz_naming_a_missing_note_file_fails_naming_it() {
    let dir = TestDir::new("piano_set_sfz_missing_file");
    let src = source(&dir);
    std::fs::remove_file(src.join("48khz24bit/024_C1v03.wav")).unwrap();
    let err = build(&args(src, dir.join("out"), 3)).unwrap_err();
    assert!(err.contains("024_C1v03.wav"), "{err}");
}

#[test]
fn a_softest_layer_with_a_raised_noise_tail_is_kept_and_reported_with_the_next_layers_tail_taken() {
    let dir = TestDir::new("piano_set_noisy_tail");
    // Layer 1 holds a floor that its strike does not outweigh much; the layers above decay cleanly.
    let src = source_with_floor(
        &dir,
        |l| 0.05 * l as f32,
        |l| if l == 1 { 0.08 } else { 0.0 },
    );
    let (manifest, log) = build(&args(src, dir.join("out"), 3)).unwrap();
    assert_eq!(
        manifest.layers[0].source_layer, 0,
        "the softest layer is still kept"
    );
    assert_eq!(manifest.layers[0].velocity_centre, 11);
    assert!(
        log.iter()
            .any(|l| l.contains("021_A0v01.wav: tail") && l.contains("taken from")),
        "{log:?}"
    );
}

#[test]
fn a_source_with_clean_tails_is_built_untouched_and_says_nothing() {
    let dir = TestDir::new("piano_set_clean_tail");
    let (_, log) = build(&args(source(&dir), dir.join("out"), 3)).unwrap();
    assert!(!log.iter().any(|l| l.contains("tail")), "{log:?}");
}

#[test]
fn a_source_with_noise_regions_builds_its_noises_into_a_set_that_loads() {
    let dir = TestDir::new("piano_set_noises");
    let src = source(&dir);
    let notes = src.join("48khz24bit");
    let sfz_path = src.join("sfz_daw/Accurate-SalamanderGrandPiano_flat.Recommended.sfz");
    let mut sfz = std::fs::read_to_string(&sfz_path).unwrap();
    sfz += "<group> trigger=release_key pitch_keytrack=0 volume=-37\n\
            <region> sample=..\\48khz24bit\\rel1.wav lokey=21 hikey=21\n\
            <region> sample=..\\48khz24bit\\rel4.wav lokey=24 hikey=24\n\
            <group> volume=-39\n<region> sample=..\\48khz24bit\\pedalD1.wav\n\
            <group> volume=-45\n<region> sample=..\\48khz24bit\\pedalU1.wav\n";
    std::fs::write(&sfz_path, sfz).unwrap();
    for file in ["rel1", "rel4", "pedalD1", "pedalU1"] {
        let burst: Vec<f32> = (0..RATE as usize / 4)
            .flat_map(|i| {
                let v = 0.3 * (i as f32 * 0.7).sin() * (1.0 - i as f32 / (RATE as f32 / 4.0));
                [v, v]
            })
            .collect();
        wav_writer::write_wav_f32(&notes.join(format!("{file}.wav")), 2, RATE, &burst).unwrap();
    }
    let out = dir.join("out");
    let (manifest, log) = build(&args(src, out.clone(), 3)).unwrap();
    let n = manifest.noises.as_ref().expect("noises");
    assert_eq!(
        n.release.iter().map(|r| r.midi).collect::<Vec<_>>(),
        vec![21, 24]
    );
    assert_eq!((n.pedal_down.len(), n.pedal_up.len()), (1, 1));
    assert!(
        log.iter().any(|l| l.starts_with("noise rel1.wav")),
        "{log:?}"
    );
    let set = piano_core::SoundSet::load(&out).expect("the built set loads, noises and all");
    assert_eq!(set.noises.as_ref().unwrap().samples.len(), 4);
}

#[test]
fn a_source_whose_sfz_has_no_noise_regions_builds_without_and_says_so() {
    let dir = TestDir::new("piano_set_no_noises");
    let (manifest, log) = build(&args(source(&dir), dir.join("out"), 3)).unwrap();
    assert!(manifest.noises.is_none());
    assert!(
        log.iter().any(|l| l.contains("no noise regions")),
        "{log:?}"
    );
}

#[test]
fn a_sampled_source_refuses_borrowed_noises() {
    let dir = TestDir::new("piano_set_borrow_refused");
    let mut a = args(source(&dir), dir.join("out"), 3);
    a.borrow_noises = Some(dir.join("elsewhere"));
    let err = build(&a).unwrap_err();
    assert!(err.contains("--borrow-noises"), "{err}");
}

/// A synthetic Knight-style source: three whole-tone keys (A-1, B-1, C#0 in its numbering), two
/// layers, a release file per key and two pedal files, none of it with an SFZ.
fn knight(dir: &TestDir) -> std::path::PathBuf {
    let src = dir.join("Upright Piano, Knight");
    let tone = |amp: f32, freq: f32, secs: f32| -> Vec<f32> {
        (0..(RATE as f32 * secs) as usize)
            .flat_map(|i| {
                let t = i as f32 / RATE as f32;
                let v = if i < 800 {
                    0.0
                } else {
                    amp * (-(t - 0.05) * 2.0).exp() * (2.0 * std::f32::consts::PI * freq * t).cos()
                };
                [v, v]
            })
            .collect()
    };
    for folder in ["Sustains", "Releases", "Pedal/On", "Pedal/Off"] {
        std::fs::create_dir_all(src.join(folder)).unwrap();
    }
    let write = |path: String, amp: f32, freq: f32| {
        wav_writer::write_wav_f32(&src.join(path), 2, RATE, &tone(amp, freq, 2.0)).unwrap();
    };
    for (i, name) in ["A-1", "B-1", "C#0"].into_iter().enumerate() {
        let freq = 440.0 + 40.0 * i as f32;
        write(format!("Sustains/Player_vl1_rr1_{name}.wav"), 0.1, freq);
        write(format!("Sustains/Player_vl2_rr1_{name}.wav"), 0.5, freq);
        write(format!("Releases/Player_rel_rr1_{name}.wav"), 0.2, 900.0);
    }
    write("Pedal/On/Player_PedOn_000.wav".into(), 0.3, 700.0);
    write("Pedal/Off/Player_PedOff_000.wav".into(), 0.3, 600.0);
    src
}

#[test]
fn a_named_source_builds_with_its_layers_every_second_root_and_its_own_noises() {
    let dir = TestDir::new("piano_set_named");
    let out = dir.join("out");
    let mut a = args(knight(&dir), out.clone(), 2);
    a.layers = None;
    a.root_step = Some(4);
    let (manifest, _) = build(&a).unwrap();
    assert_eq!(manifest.name, "upright-knight");
    assert_eq!(
        manifest.roots.iter().map(|r| r.midi).collect::<Vec<_>>(),
        vec![21, 25],
        "A-1 is MIDI 21 and C#0 MIDI 25; every fourth key counted from the lowest"
    );
    assert_eq!(manifest.layers.len(), 2);
    assert_eq!(
        manifest
            .layers
            .iter()
            .map(|l| l.velocity_centre)
            .collect::<Vec<_>>(),
        vec![32, 96]
    );
    let (soft, hard) = (manifest.layers[0].level_db, manifest.layers[1].level_db);
    assert!(
        (hard - soft - 14.0).abs() < 1.0,
        "the files' levels are kept as recorded, not equalised: {soft} {hard}"
    );
    let noises = manifest.noises.expect("the source's own noises");
    assert_eq!(
        noises.release.iter().map(|r| r.midi).collect::<Vec<_>>(),
        vec![21, 23, 25],
        "the source's own keys, not the roots kept: the engine plays the nearest"
    );
    assert_eq!((noises.pedal_down.len(), noises.pedal_up.len()), (1, 1));
}

/// A synthetic Meta-style source: A0 only, four layers, named `INSPiano_Vel0<n>_A0_01.wav`.
fn meta(dir: &TestDir) -> std::path::PathBuf {
    let src = dir.join("MetaPiano");
    std::fs::create_dir_all(src.join("wav")).unwrap();
    for layer in 1..=4 {
        let audio: Vec<f32> = (0..RATE as usize * 2)
            .flat_map(|i| {
                let t = i as f32 / RATE as f32;
                let v = 0.05
                    * layer as f32
                    * (-(t * 2.0)).exp()
                    * (2.0 * std::f32::consts::PI * 27.5 * 16.0 * t).cos();
                [v, v]
            })
            .collect();
        wav_writer::write_wav_f32(
            &src.join(format!("wav/INSPiano_Vel0{layer}_A0_01.wav")),
            2,
            RATE,
            &audio,
        )
        .unwrap();
    }
    src
}

#[test]
fn an_upright_built_from_one_source_takes_its_noises_from_another() {
    let dir = TestDir::new("piano_set_noise_source");
    let out = dir.join("out");
    let mut a = args(meta(&dir), out, 4);
    a.noise_source = Some(knight(&dir));
    let (manifest, _) = build(&a).unwrap();
    assert_eq!(manifest.name, "upright");
    assert_eq!(
        manifest.roots.iter().map(|r| r.midi).collect::<Vec<_>>(),
        vec![21]
    );
    let noises = manifest.noises.expect("the Knight's noises");
    assert_eq!(
        noises.release.iter().map(|r| r.midi).collect::<Vec<_>>(),
        vec![21, 23, 25],
        "one release noise per Knight key, the octave numbering shifted up by one"
    );
    assert_eq!((noises.pedal_down.len(), noises.pedal_up.len()), (1, 1));
}

#[test]
fn a_noise_source_that_names_no_noise_files_is_refused() {
    let dir = TestDir::new("piano_set_noise_source_none");
    let mut a = args(meta(&dir), dir.join("out"), 4);
    // The Meta source itself has no noise files.
    a.noise_source = Some(meta(&dir));
    let err = build(&a).unwrap_err();
    assert!(err.contains("--noise-source"), "{err}");
}

#[test]
fn a_sampled_source_refuses_a_noise_source() {
    let dir = TestDir::new("piano_set_sfz_noise_source");
    let mut a = args(source(&dir), dir.join("out"), 3);
    a.noise_source = Some(knight(&dir));
    assert!(build(&a).unwrap_err().contains("--noise-source"));
}

#[test]
fn a_tuning_override_replaces_the_measured_cents_of_its_root_only() {
    let named: crate::set::Named = serde_json::from_str(
        r#"{"pattern": "{note}", "velocity_ranges": [[1, 127]], "cents_override": [[108, 36.0]]}"#,
    )
    .unwrap();
    assert_eq!(named.stored_cents(108, 43.0), 36.0);
    assert_eq!(named.stored_cents(105, 20.5), 20.5);
}

/// A soft pluck: a swell to 0.1 over frames 1 000 to 4 000, then the pluck's 0.3 decaying.
fn soft_pluck() -> Vec<f32> {
    (0..RATE as usize * 2)
        .flat_map(|i| {
            let t = (i as f32 - 4_000.0) / RATE as f32;
            let v = match i {
                0..=999 => 0.0,
                1_000..=3_999 => 0.1 * (i - 1_000) as f32 / 3_000.0,
                _ => 0.3 * (-t * 2.0).exp() * (2.0 * std::f32::consts::PI * 300.0 * t).cos(),
            };
            [v, v]
        })
        .collect()
}

/// A synthetic harpsichord source: two keys, one file each for the note and its release, no
/// layer in the names and no pedal folders.
fn harpsichord(dir: &TestDir) -> std::path::PathBuf {
    let src = dir.join("Harpsichord, Unk");
    for (folder, kind) in [("Sustains", "Sus"), ("Releases", "Rel")] {
        std::fs::create_dir_all(src.join(folder)).unwrap();
        for name in ["F0", "G#0"] {
            let audio = soft_pluck();
            let path = src.join(format!("{folder}/Harpsi4_{kind}_Main_{name}_rr1.wav"));
            wav_writer::write_wav_f32(&path, 2, RATE, &audio).unwrap();
        }
    }
    src
}

#[test]
fn a_one_layer_source_without_pedal_folders_builds_a_harpsichord_set_that_loads() {
    let dir = TestDir::new("piano_set_harpsichord");
    let out = dir.join("out");
    let mut a = args(harpsichord(&dir), out.clone(), 1);
    a.layers = None;
    a.root_step = Some(3);
    let (manifest, _) = build(&a).unwrap();
    assert_eq!(manifest.kind, piano_core::SetKind::Harpsichord);
    assert_eq!(manifest.layers.len(), 1);
    let noises = manifest.noises.as_ref().expect("the release sounds");
    assert_eq!(
        (
            noises.release.len(),
            noises.pedal_down.len(),
            noises.pedal_up.len()
        ),
        (2, 0, 0)
    );
    let set = piano_core::SoundSet::load(&out).unwrap();
    assert_eq!(set.kind, piano_core::SetKind::Harpsichord);
}

#[test]
fn a_harpsichord_note_and_release_start_at_a_tenth_of_the_peak_and_the_note_carries_its_gain() {
    let dir = TestDir::new("piano_set_harpsichord_soft");
    let out = dir.join("out");
    let mut a = args(harpsichord(&dir), out.clone(), 1);
    a.layers = None;
    let (manifest, _) = build(&a).unwrap();
    // The swell reaches a tenth of the 0.3 peak at frame 1 900, the pluck is 2 100 frames on.
    let peak_frame = |file: &str| {
        let d = audio_decode::decode_mono_or_stereo(&out.join(file)).unwrap();
        let at =
            (0..d.samples.len()).max_by(|&x, &y| d.samples[x].abs().total_cmp(&d.samples[y].abs()));
        at.unwrap() / usize::from(d.channels)
    };
    let note = &manifest.roots[0].samples[0];
    let release = &manifest.noises.as_ref().unwrap().release[0].sample;
    for file in [&note.file, &release.file] {
        assert!(peak_frame(file).abs_diff(2_130) < 100, "{file}");
    }
    // Back to the source's peak: the file's 0.89 (-1 dBFS) times the gain, less the notes' 8.6 dB.
    let restored = peak(&out.join(&note.file)) * note.gain / decibel::db_to_gain(8.6);
    assert!((restored - 0.3).abs() < 0.01, "{restored}");
    let (audio, onset) = (
        soft_pluck(),
        crate::cut::onset_frame(&soft_pluck(), 2, RATE, Some(0.1)),
    );
    let level = crate::cut::level_db(&audio, 2, RATE, Some(0.1)).unwrap();
    assert!((manifest.layers[0].level_db - level).abs() < 0.01);
    let fit = crate::measure::fit_decay(&onsets::mono_of(&audio, 2), RATE, onset.unwrap());
    assert_eq!(note.decay, fit.ok());
}
