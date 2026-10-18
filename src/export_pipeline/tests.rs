use super::*;
use std::f64::consts::PI;

const RATE: u32 = 48_000;
/// Odd on purpose, so length rounding and padding show.
const FRAMES: usize = 48_001;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("export_pipeline_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn db(x: f64) -> f64 {
    20.0 * x.max(1e-12).log10()
}

fn sine(amp_db: f64, hz: f64, rate: u32, frames: usize) -> Vec<f32> {
    let a = 10f64.powf(amp_db / 20.0);
    let mut v = Vec::with_capacity(frames * 2);
    for n in 0..frames {
        let s = (a * (2.0 * PI * hz * n as f64 / rate as f64).sin()) as f32;
        v.push(s);
        v.push(s);
    }
    v
}

/// Stands in for a render: a float WAV in a temp folder.
fn source_of(dir: &Path, samples: &[f32]) -> ExportSource {
    let path = dir.join("render.wav");
    wav_writer::write_wav_f32(&path, 2, RATE, samples).unwrap();
    ExportSource {
        path,
        sample_rate: RATE,
        channels: 2,
        frames: (samples.len() / 2) as u64,
    }
}

fn request(dir: &Path, formats: &[ExportFormat], rate: u32) -> ExportRequest {
    ExportRequest {
        formats: formats.to_vec(),
        sample_rate: rate,
        dither: DitherMode::Tpdf,
        normalise: Normalise::Off,
        tags: ExportTags {
            title: "Short Title".into(),
            artist: "Some Artist".into(),
        },
        out_dir: dir.join("out"),
        name: "song".into(),
        master: true,
        stems: Vec::new(),
    }
}

/// False (with a note) when this machine has no libsndfile encoder for
/// `format`; CI may lack it.
fn can_encode(format: ExportFormat, rate: u32) -> bool {
    match format.availability(rate) {
        Ok(()) => true,
        Err(why) => {
            eprintln!("skipped {}: {why}", format.label());
            false
        }
    }
}

fn decode(path: &Path) -> (Vec<f32>, u32) {
    let d = audio_decode::decode_audio_file(path).unwrap();
    (d.samples, d.sample_rate)
}

fn peak_db(samples: &[f32], from: usize, to: usize) -> f64 {
    let p = samples[from * 2..to * 2]
        .iter()
        .step_by(2)
        .fold(0f64, |p, &s| p.max(s.abs() as f64));
    db(p)
}

fn measure_file(path: &Path) -> (f64, f64) {
    let (samples, rate) = decode(path);
    let mut meter = LoudnessMeter::new(rate, 2);
    meter.push_interleaved(&samples);
    meter.push_interleaved(&[0.0; 16]);
    (meter.integrated_lufs(), meter.true_peak_dbtp())
}

fn goertzel_amplitude(left: &[f32], hz: f64, rate: u32) -> f64 {
    let (mut re, mut im) = (0f64, 0f64);
    for (n, &s) in left.iter().enumerate() {
        let a = 2.0 * PI * hz * n as f64 / rate as f64;
        re += s as f64 * a.cos();
        im += s as f64 * a.sin();
    }
    2.0 * (re * re + im * im).sqrt() / left.len() as f64
}

const ALL_FORMATS: [ExportFormat; 10] = [
    ExportFormat::Wav16,
    ExportFormat::Wav24,
    ExportFormat::Wav32f,
    ExportFormat::Flac16,
    ExportFormat::Flac24,
    ExportFormat::Mp3Cbr320,
    ExportFormat::Mp3V0,
    ExportFormat::Mp3V2,
    ExportFormat::OggQ8,
    ExportFormat::OggQ5,
];

/// The length a Vorbis stream declares: its last page's granule position.
fn ogg_length(path: &Path) -> u64 {
    let bytes = std::fs::read(path).unwrap();
    let last = bytes.windows(4).rposition(|w| w == b"OggS").unwrap();
    i64::from_le_bytes(bytes[last + 6..last + 14].try_into().unwrap()) as u64
}

/// How many frames the decoded 1 kHz tone is late against the source tone
/// (searched within a quarter period of the tone, around the middle).
fn lag_against_sine(samples: &[f32], rate: u32) -> i64 {
    let reference = sine(-6.0, 1000.0, rate, samples.len() / 2);
    let (from, len) = (samples.len() / 4, 2000usize);
    let mut best = (0i64, f64::MIN);
    for lag in -20i64..=20 {
        let mut c = 0f64;
        for i in 0..len {
            let f = from + i;
            c += samples[(f as i64 + lag) as usize * 2] as f64 * reference[f * 2] as f64;
        }
        if c > best.1 {
            best = (lag, c);
        }
    }
    best.0
}

#[test]
fn every_format_at_every_rate_decodes_back_at_the_exact_length_and_level() {
    let dir = temp_dir("roundtrip");
    let source = source_of(&dir, &sine(-6.0, 1000.0, RATE, FRAMES));
    for rate in [44_100u32, 48_000, 96_000] {
        for format in ALL_FORMATS {
            if !can_encode(format, rate) {
                continue;
            }
            let req = request(&dir, &[format], rate);
            let result = run_export(&req, &source.clone().into());
            let file = &result.files[0];
            let written = file
                .result
                .as_ref()
                .unwrap_or_else(|e| panic!("{format:?}: {e}"));
            let out_rate = format.effective_rate(rate);
            let expected = (FRAMES as f64 * out_rate as f64 / RATE as f64).round() as usize;
            let (samples, decoded_rate) = decode(&file.path);
            assert_eq!(decoded_rate, out_rate, "{format:?} at {rate}");
            if format.encoding() == Some(Encoding::OggQ8)
                || format.encoding() == Some(Encoding::OggQ5)
            {
                // The file's own length (final granule position) is exact,
                // and the import stops there too.
                assert_eq!(
                    ogg_length(&file.path),
                    expected as u64,
                    "{format:?} at {rate}"
                );
            }
            assert_eq!(samples.len() / 2, expected, "{format:?} at {rate}: frames");
            assert_eq!(
                lag_against_sine(&samples, out_rate),
                0,
                "{format:?} at {rate}: lag"
            );
            assert_eq!(written.frames as usize, expected, "{format:?} at {rate}");
            let level = peak_db(&samples, expected / 4, expected * 3 / 4);
            let tolerance = if format.is_lossy() { 0.5 } else { 0.05 };
            println!("{format:?} at {rate}: {expected} frames, peak {level:.3} dBFS");
            assert!(
                (level + 6.0).abs() < tolerance,
                "{format:?} at {rate}: {level} dBFS"
            );
        }
    }
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn sixteen_bit_output_is_dithered_with_no_truncation_harmonics() {
    let dir = temp_dir("dither");
    // About one 16-bit LSB peak: a plain truncation turns it into a
    // staircase with odd harmonics.
    let source = source_of(&dir, &sine(-90.0, 1000.0, RATE, 48_000));
    let left_of = |samples: &[f32]| samples.iter().step_by(2).copied().collect::<Vec<f32>>();
    let harmonic = |mode: DitherMode| {
        let mut req = request(&dir, &[ExportFormat::Wav16], RATE);
        req.dither = mode;
        let result = run_export(&req, &source.clone().into());
        let (out, _) = decode(&result.files[0].path);
        let left = left_of(&out);
        let lsb = 1.0 / 32768.0;
        let error_rms = (left
            .iter()
            .zip(left_of(&sine(-90.0, 1000.0, RATE, 48_000)))
            .map(|(&o, i)| ((o - i) as f64 / lsb).powi(2))
            .sum::<f64>()
            / left.len() as f64)
            .sqrt();
        let odd: f64 = [3000.0, 5000.0, 7000.0]
            .iter()
            .map(|&hz| goertzel_amplitude(&left, hz, RATE).powi(2))
            .sum::<f64>()
            .sqrt()
            / lsb;
        (odd, error_rms)
    };
    let (plain_harmonics, plain_error) = harmonic(DitherMode::Off);
    let (tpdf_harmonics, tpdf_error) = harmonic(DitherMode::Tpdf);
    let (shaped_harmonics, _) = harmonic(DitherMode::TpdfNoiseShaped);
    println!(
        "odd harmonics (LSB): off {plain_harmonics:.4}, tpdf {tpdf_harmonics:.4}, shaped {shaped_harmonics:.4}; error rms: off {plain_error:.3}, tpdf {tpdf_error:.3}"
    );
    assert!(
        plain_harmonics > 0.05,
        "undithered rounding must show harmonics"
    );
    assert!(tpdf_harmonics < plain_harmonics / 5.0, "{tpdf_harmonics}");
    assert!(
        shaped_harmonics < plain_harmonics / 5.0,
        "{shaped_harmonics}"
    );
    // TPDF of +-1 LSB: error power 1/4 LSB^2 (plus the rounding).
    assert!((0.4..0.7).contains(&tpdf_error), "{tpdf_error}");
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn float_output_is_the_gained_source_bit_for_bit_and_never_dithered() {
    let dir = temp_dir("float");
    let samples = sine(-9.0, 440.0, RATE, 10_000);
    let source = source_of(&dir, &samples);
    let mut req = request(&dir, &[ExportFormat::Wav32f], RATE);
    req.dither = DitherMode::TpdfNoiseShaped;
    req.normalise = Normalise::Peak { ceiling_dbtp: -1.0 };
    let result = run_export(&req, &source.clone().into());
    let gain = 10f64.powf(result.gain_db / 20.0) as f32;
    assert!((result.gain_db - 8.0).abs() < 0.1, "{}", result.gain_db);
    let (out, _) = decode(&result.files[0].path);
    let expected: Vec<f32> = samples.iter().map(|&s| s * gain).collect();
    assert_eq!(out, expected);
    // Only the integer outputs have a quantiser to dither with.
    for format in ALL_FORMATS {
        let integer = matches!(
            format,
            ExportFormat::Wav16 | ExportFormat::Wav24 | ExportFormat::Flac16 | ExportFormat::Flac24
        );
        assert_eq!(format.integer_bits().is_some(), integer, "{format:?}");
    }
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn the_fast_path_copies_the_master_samples_bit_for_bit() {
    let dir = temp_dir("fast");
    let source = source_of(&dir, &sine(-6.0, 1000.0, RATE, 5000));
    let req = request(&dir, &[ExportFormat::Wav32f], RATE);
    let result = run_export(&req, &source.clone().into());
    assert!(result.all_written());
    let (out, master) = (
        audio_decode::decode_audio_file(&result.files[0].path).unwrap(),
        audio_decode::decode_audio_file(&source.path).unwrap(),
    );
    assert_eq!(out.samples, master.samples);
    assert!(!part_path(&result.files[0].path).exists());
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn loudness_normalising_reaches_the_target() {
    let dir = temp_dir("lufs");
    let source = source_of(&dir, &sine(-6.0, 1000.0, RATE, 96_000));
    for rate in [48_000u32, 44_100] {
        let mut req = request(&dir, &[ExportFormat::Wav32f], rate);
        req.normalise = Normalise::Loudness {
            target_lufs: -14.0,
            ceiling_dbtp: -1.0,
        };
        let result = run_export(&req, &source.clone().into());
        assert_eq!(result.normalise_note, None);
        let (lufs, true_peak) = measure_file(&result.files[0].path);
        println!("loudness at {rate}: {lufs:.3} LUFS, {true_peak:.2} dBTP");
        assert!((lufs + 14.0).abs() < 0.1, "{lufs}");
    }
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn loudness_normalising_stops_at_the_true_peak_ceiling_and_says_so() {
    let dir = temp_dir("lufs_ceiling");
    // A quiet tone with sparse full-scale-ish clicks: loud peaks, low loudness.
    let mut samples = sine(-30.0, 1000.0, RATE, 96_000);
    for n in (0..96_000).step_by(24_000) {
        samples[n * 2] = 0.9;
        samples[n * 2 + 1] = 0.9;
    }
    let source = source_of(&dir, &samples);
    let mut req = request(&dir, &[ExportFormat::Wav32f], RATE);
    req.normalise = Normalise::Loudness {
        target_lufs: -14.0,
        ceiling_dbtp: -1.0,
    };
    let result = run_export(&req, &source.clone().into());
    let note = result
        .normalise_note
        .clone()
        .expect("the ceiling stopped the gain");
    assert!(note.starts_with("reached -1.0 dBTP at -"), "{note}");
    let (lufs, true_peak) = measure_file(&result.files[0].path);
    println!("{note}; measured {lufs:.2} LUFS, {true_peak:.3} dBTP");
    assert!((true_peak + 1.0).abs() < 0.05, "{true_peak}");
    assert!(lufs < -14.0 - 0.5, "{lufs}");
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn peak_normalising_puts_the_true_peak_on_the_ceiling() {
    let dir = temp_dir("peak");
    let source = source_of(&dir, &sine(-20.0, 3150.0, RATE, 20_000));
    for ceiling in [-1.0, -3.0] {
        let mut req = request(&dir, &[ExportFormat::Wav32f], RATE);
        req.normalise = Normalise::Peak {
            ceiling_dbtp: ceiling,
        };
        let result = run_export(&req, &source.clone().into());
        let (_, true_peak) = measure_file(&result.files[0].path);
        println!("peak to {ceiling}: {true_peak:.3} dBTP");
        assert!((true_peak - ceiling).abs() < 0.05, "{true_peak}");
    }
    std::fs::remove_dir_all(dir).ok();
}

fn read_tags(path: &Path) -> Vec<String> {
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;
    use symphonia::core::probe::Hint;
    let mss = MediaSourceStream::new(
        Box::new(std::fs::File::open(path).unwrap()),
        Default::default(),
    );
    let mut hint = Hint::new();
    hint.with_extension(path.extension().unwrap().to_str().unwrap());
    let mut probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .unwrap();
    let mut tags = Vec::new();
    if let Some(m) = probed.metadata.get() {
        if let Some(r) = m.current() {
            tags.extend(r.tags().iter().map(|t| t.value.to_string()));
        }
    }
    if let Some(r) = probed.format.metadata().current() {
        tags.extend(r.tags().iter().map(|t| t.value.to_string()));
    }
    tags
}

#[test]
fn tags_are_written_to_every_container() {
    let dir = temp_dir("tags");
    let source = source_of(&dir, &sine(-12.0, 1000.0, RATE, 24_000));
    for format in [
        ExportFormat::Wav32f,
        ExportFormat::Wav16,
        ExportFormat::Wav24,
        ExportFormat::Flac24,
        ExportFormat::Mp3V2,
        ExportFormat::OggQ5,
    ] {
        if !can_encode(format, RATE) {
            continue;
        }
        let result = run_export(&request(&dir, &[format], RATE), &source.clone().into());
        let path = &result.files[0].path;
        result.files[0].result.as_ref().unwrap();
        let tags = read_tags(path);
        println!("{format:?}: {tags:?}");
        assert!(
            tags.iter()
                .any(|t| t.trim_end_matches('\0') == "Short Title"),
            "{format:?}: {tags:?}"
        );
        assert!(
            tags.iter()
                .any(|t| t.trim_end_matches('\0') == "Some Artist"),
            "{format:?}: {tags:?}"
        );
    }
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn wav32f_tags_survive_the_written_path_and_untagged_still_decodes() {
    let dir = temp_dir("tags32");
    let source = source_of(&dir, &sine(-12.0, 1000.0, RATE, 24_000));
    let mut normalised = request(&dir, &[ExportFormat::Wav32f], RATE);
    normalised.normalise = Normalise::Peak { ceiling_dbtp: -1.0 };
    let other_rate = request(&dir, &[ExportFormat::Wav32f], 44_100);
    for req in [normalised, other_rate] {
        let result = run_export(&req, &source.clone().into());
        result.files[0].result.as_ref().unwrap();
        let tags = read_tags(&result.files[0].path);
        for want in ["Short Title", "Some Artist"] {
            assert!(
                tags.iter().any(|t| t.trim_end_matches('\0') == want),
                "{want}: {tags:?}"
            );
        }
    }
    let mut bare = request(&dir, &[ExportFormat::Wav32f], RATE);
    bare.tags = ExportTags::default();
    let result = run_export(&bare, &source.clone().into());
    audio_decode::decode_audio_file(&result.files[0].path).unwrap();
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn cancelling_mid_encode_leaves_no_part_and_no_final_file() {
    let formats = [ExportFormat::Wav24, ExportFormat::Mp3Cbr320];
    if !can_encode(ExportFormat::Mp3Cbr320, RATE) {
        return;
    }
    let dir = temp_dir("cancel");
    let source = source_of(&dir, &sine(-6.0, 1000.0, RATE, 48_000 * 90));
    let req = request(&dir, &formats, RATE);
    let mut job = ExportJob::start(req.clone(), source.into());
    while job.progress().fraction < 0.4 && !job.is_finished() {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    job.cancel();
    let result = job.wait().unwrap();
    assert!(result.cancelled, "the export finished before the cancel");
    assert!(result.files.is_empty());
    let left: Vec<_> = std::fs::read_dir(&req.out_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert!(left.is_empty(), "{left:?}");
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn a_write_error_removes_the_partials_and_reports_why() {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_dir("readonly");
    let source = source_of(&dir, &sine(-6.0, 1000.0, RATE, 5000));
    let req = request(&dir, &[ExportFormat::Wav16, ExportFormat::Flac16], RATE);
    std::fs::create_dir_all(&req.out_dir).unwrap();
    std::fs::set_permissions(&req.out_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    if std::fs::File::create(req.out_dir.join("probe")).is_ok() {
        eprintln!("skipped: this user can write to a read-only folder");
        std::fs::set_permissions(&req.out_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::remove_dir_all(dir).ok();
        return;
    }
    let result = run_export(&req, &source.clone().into());
    assert!(!result.all_written());
    assert_eq!(result.files.len(), 2);
    for file in &result.files {
        assert!(file.result.is_err(), "{:?}", file.format);
        assert!(!file.path.exists() && !part_path(&file.path).exists());
    }
    std::fs::set_permissions(&req.out_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(std::fs::read_dir(&req.out_dir).unwrap().count(), 0);
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn without_libsndfile_only_the_wav_formats_are_written() {
    let dir = temp_dir("nolib");
    let source = source_of(&dir, &sine(-6.0, 1000.0, RATE, 5000));
    let missing = Sndfile::load_named("libsndfile-not-there.so.9");
    for format in ALL_FORMATS {
        let available = format.availability_with(&missing, RATE);
        assert_eq!(available.is_ok(), format.encoding().is_none(), "{format:?}");
        if let Err(why) = available {
            assert!(why.contains("not installed"), "{why}");
        }
    }
    let req = request(
        &dir,
        &[
            ExportFormat::Wav16,
            ExportFormat::Flac16,
            ExportFormat::Mp3V0,
        ],
        RATE,
    );
    let result = run_with(&req, &source.clone().into(), &Control::new(), &missing);
    assert!(result.files[0].result.is_ok());
    assert!(result.files[1]
        .result
        .as_ref()
        .unwrap_err()
        .contains("not installed"));
    assert!(result.files[2].result.is_err());
    let names: Vec<_> = std::fs::read_dir(&req.out_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(names, vec!["song.wav".to_string()]);
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn a_hot_lossy_file_warns_and_a_normalised_one_does_not() {
    if !can_encode(ExportFormat::Mp3V2, RATE) {
        return;
    }
    let dir = temp_dir("warn");
    let source = source_of(&dir, &sine(-0.5, 1000.0, RATE, 24_000));
    let mut req = request(&dir, &[ExportFormat::Mp3V2, ExportFormat::Flac16], RATE);
    let hot = run_export(&req, &source.clone().into());
    assert_eq!(hot.warnings.len(), 1, "{:?}", hot.warnings);
    assert!(hot.warnings[0].contains("MP3 V2"), "{:?}", hot.warnings);
    req.normalise = Normalise::Peak { ceiling_dbtp: -1.0 };
    assert!(run_export(&req, &source.clone().into()).warnings.is_empty());
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn file_names_are_made_safe() {
    assert_eq!(sanitise_file_name("My Song"), "My Song");
    assert_eq!(
        sanitise_file_name("a/b\\c:d*e?f\"g<h>i|j"),
        "a_b_c_d_e_f_g_h_i_j"
    );
    assert_eq!(sanitise_file_name("  ..hidden.. "), "hidden");
    assert_eq!(sanitise_file_name("tab\there\n"), "tab_here");
    assert_eq!(sanitise_file_name(""), "Untitled");
    assert_eq!(sanitise_file_name("..."), "Untitled");
    assert_eq!(sanitise_file_name("Café ♪"), "Café ♪");
    assert_eq!(sanitise_file_name(&"x".repeat(300)).chars().count(), 100);
}

#[test]
fn the_existing_files_check_lists_only_targets_that_exist() {
    let dir = temp_dir("existing");
    let req = request(
        &dir,
        &[
            ExportFormat::Wav24,
            ExportFormat::Flac24,
            ExportFormat::Wav16,
        ],
        RATE,
    );
    assert!(existing_files(&req).is_empty());
    std::fs::create_dir_all(&req.out_dir).unwrap();
    std::fs::write(req.out_dir.join("song.flac"), b"x").unwrap();
    std::fs::write(req.out_dir.join("other.wav"), b"x").unwrap();
    assert_eq!(existing_files(&req), vec![req.out_dir.join("song.flac")]);
    // WAV 16 shares WAV 24's file name and is dropped.
    assert_eq!(req.target_paths().len(), 2);
    std::fs::write(req.out_dir.join("song.wav"), b"x").unwrap();
    assert_eq!(existing_files(&req).len(), 2);
    std::fs::remove_dir_all(dir).ok();
}

fn stem_label(number: usize, name: &str) -> StemLabel {
    StemLabel {
        number,
        name: name.to_string(),
    }
}

#[test]
fn a_stem_file_is_named_after_the_project_its_track_number_and_its_track() {
    let dir = temp_dir("stem-names");
    let mut req = request(&dir, &[ExportFormat::Wav24, ExportFormat::Flac24], RATE);
    req.name = "My Song".into();
    let bass = stem_label(3, "Bass");
    assert_eq!(
        req.stem_target_path(ExportFormat::Wav24, &bass),
        req.out_dir.join("My Song - 03 Bass.wav")
    );
    assert_eq!(
        req.stem_target_path(ExportFormat::Flac24, &stem_label(12, "Lead/Pad: 1")),
        req.out_dir.join("My Song - 12 Lead_Pad_ 1.flac")
    );
    req.stems = vec![bass, stem_label(4, "Keys")];
    assert_eq!(
        req.target_paths().len(),
        6,
        "master and two stems, two formats"
    );
    req.master = false;
    assert_eq!(req.target_paths().len(), 4);
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn the_existing_files_check_lists_stem_files_too() {
    let dir = temp_dir("stem-existing");
    let mut req = request(&dir, &[ExportFormat::Wav24], RATE);
    req.stems = vec![stem_label(1, "Drums"), stem_label(2, "Bass")];
    std::fs::create_dir_all(&req.out_dir).unwrap();
    std::fs::write(req.out_dir.join("song - 02 Bass.wav"), b"x").unwrap();
    std::fs::write(req.out_dir.join("song - 03 Bass.wav"), b"x").unwrap();
    assert_eq!(
        existing_files(&req),
        vec![req.out_dir.join("song - 02 Bass.wav")]
    );
    std::fs::write(req.out_dir.join("song.wav"), b"x").unwrap();
    assert_eq!(existing_files(&req).len(), 2);
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn stems_are_never_normalised_but_the_master_is() {
    let dir = temp_dir("stem-normalise");
    let quiet = sine(-30.0, 1000.0, RATE, 24_000);
    let master = source_of(&dir, &quiet);
    let stem_path = dir.join("stem.wav");
    wav_writer::write_wav_f32(&stem_path, 2, RATE, &quiet).unwrap();
    let stem = ExportSource {
        path: stem_path,
        ..master.clone()
    };
    let inputs = ExportInputs {
        master: Some(master),
        stems: vec![StemInput {
            label: stem_label(1, "Quiet"),
            source: stem,
        }],
    };
    for normalise in [
        Normalise::Peak { ceiling_dbtp: -1.0 },
        Normalise::Loudness {
            target_lufs: -14.0,
            ceiling_dbtp: -1.0,
        },
    ] {
        let mut req = request(&dir, &[ExportFormat::Wav32f], RATE);
        req.normalise = normalise;
        req.stems = vec![stem_label(1, "Quiet")];
        let result = run_export(&req, &inputs);
        assert!(result.all_written(), "{result:?}");
        assert_eq!(result.files.len(), 2);
        assert!(result.gain_db > 10.0, "the master is turned up");
        let (master_out, _) = decode(&req.target_path(ExportFormat::Wav32f));
        let (stem_out, _) = decode(&req.stem_target_path(ExportFormat::Wav32f, &req.stems[0]));
        assert!(master_out.iter().fold(0f32, |p, s| p.max(s.abs())) > 0.1);
        assert_eq!(stem_out, quiet, "the stem keeps its level");
    }
    std::fs::remove_dir_all(dir).ok();
}
