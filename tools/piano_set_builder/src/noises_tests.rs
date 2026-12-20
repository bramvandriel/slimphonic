use crate::encode::Codec;
use crate::noises::{borrow, build, cut_noise, read_regions, regions_from_files, Region, Regions};
use piano_core::manifest::{Manifest, NoiseSample, Noises, ReleaseNoise, SetKind, VERSION};
use test_tmp::TestDir;

const RATE: u32 = 48_000;

fn sfz(dir: &TestDir, text: &str) -> std::path::PathBuf {
    let path = dir.join("noises.sfz");
    std::fs::write(&path, text).unwrap();
    path
}

const REGIONS: &str = "\
<group> trigger=release_key pitch_keytrack=0 volume=-37
<region> sample=..\\48khz24bit\\rel4.flac lokey=24 hikey=24
<region> sample=..\\48khz24bit\\rel1.flac lokey=21 hikey=21
<group> volume=-39 lokey=-1 hikey=-1
<region> sample=..\\48khz24bit\\pedalD1.flac lorand=0 hirand=0.5
<region> sample=..\\48khz24bit\\pedalD2.flac lorand=0.5 hirand=1
<group> volume=-45 lokey=-1 hikey=-1
<region> sample=..\\48khz24bit\\pedalU1.flac lorand=0 hirand=0.5
<group> trigger=release volume=-21
<region> sample=..\\48khz24bit\\harmLA0.flac lokey=21 hikey=22
<group> volume=0
<region> sample=..\\48khz24bit\\021_A0v01.flac lokey=21 hikey=21
";

/// A burst of noise `secs` long at `amp`, after `lead` frames of silence, then `tail` frames of
/// `tail_amp`, as mono.
fn burst(lead: usize, secs: f32, amp: f32, tail: usize, tail_amp: f32) -> Vec<f32> {
    let n = (secs * RATE as f32) as usize;
    let mut s = 1u32;
    let mut next = |amp: f32| {
        s ^= s << 13;
        s ^= s >> 17;
        s ^= s << 5;
        amp * ((s as f32 / u32::MAX as f32) * 2.0 - 1.0)
    };
    let mut out = vec![0.0; lead];
    out.extend((0..n).map(|_| next(amp)));
    out.extend((0..tail).map(|_| next(tail_amp)));
    out
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32).sqrt()
}

#[test]
fn the_sfz_noise_regions_are_read_with_their_keys_and_levels() {
    let dir = TestDir::new("piano_noises_sfz");
    let regions = read_regions(&sfz(&dir, REGIONS)).unwrap();
    let region = |file: &str, db: f32| Region {
        file: file.to_string(),
        db,
    };
    // By key, whatever order the SFZ lists them; the sampled releases and notes are not noises.
    assert_eq!(
        regions.release,
        vec![
            (21, region("rel1.flac", -37.0)),
            (24, region("rel4.flac", -37.0))
        ]
    );
    assert_eq!(
        regions.pedal_down,
        vec![region("pedalD1.flac", -39.0), region("pedalD2.flac", -39.0)]
    );
    assert_eq!(regions.pedal_up, vec![region("pedalU1.flac", -45.0)]);
}

#[test]
fn a_release_region_that_follows_the_pitch_or_spans_keys_is_refused_naming_the_file() {
    let dir = TestDir::new("piano_noises_sfz_bad");
    let tracks =
        "<group> trigger=release_key volume=-37\n<region> sample=rel1.flac lokey=21 hikey=21\n";
    let err = read_regions(&sfz(&dir, tracks)).unwrap_err();
    assert!(err.contains("rel1.flac"), "{err}");
    let spans = "<group> trigger=release_key pitch_keytrack=0\n<region> sample=rel2.flac lokey=21 hikey=23\n";
    let err = read_regions(&sfz(&dir, spans)).unwrap_err();
    assert!(err.contains("rel2.flac"), "{err}");
}

#[test]
fn a_noise_is_cut_with_its_onset_on_the_two_millisecond_pre_roll() {
    let cut = cut_noise(&burst(4_800, 0.2, 0.5, 0, 0.0), RATE, None).unwrap();
    let pre = (0.002 * RATE as f32) as usize;
    assert!(rms(&cut[..pre / 2]) < 0.02, "the lead is nearly silent");
    // The burst's body follows within a couple of milliseconds of the pre-roll.
    assert!(rms(&cut[pre + 100..pre + 600]) > 0.2);
    assert!(
        cut.len() < 4_800 + (0.3 * RATE as f32) as usize,
        "the 0.1 s lead is gone"
    );
}

#[test]
fn a_noise_is_trimmed_where_its_tail_has_died_away_and_never_past_the_cap() {
    // 0.1 s of noise, then 3 s at -90 dB re it: kept to about the burst.
    let cut = cut_noise(
        &burst(2_400, 0.1, 0.5, 3 * RATE as usize, 0.5 * 3e-5),
        RATE,
        None,
    )
    .unwrap();
    assert!(
        (cut.len() as f32 / RATE as f32) < 0.2,
        "{} s",
        cut.len() as f32 / RATE as f32
    );
    // 5 s of steady noise: the cap.
    let long = cut_noise(&burst(2_400, 5.0, 0.5, 0, 0.0), RATE, None).unwrap();
    assert!((long.len() as f32 / RATE as f32 - 1.5).abs() < 0.02);
}

#[test]
fn a_cut_noise_fades_to_silence_so_the_cut_never_clicks() {
    let cut = cut_noise(&burst(2_400, 5.0, 0.5, 0, 0.0), RATE, None).unwrap();
    let last = cut.len() - 1;
    assert!(cut[last].abs() < 0.01 && cut[last - 1].abs() < 0.02);
    assert!(rms(&cut[last - 100..]) < 0.15 * rms(&cut[1_000..5_000]));
}

#[test]
fn a_silent_noise_file_is_an_error() {
    assert!(cut_noise(&vec![0.0; 10_000], RATE, None).is_err());
}

/// A source folder with stereo noise files for keys 21 and 24 and two takes of each pedal noise.
fn source(dir: &TestDir) -> (std::path::PathBuf, std::path::PathBuf) {
    let notes = dir.join("48khz24bit");
    std::fs::create_dir_all(&notes).unwrap();
    for (file, amp) in [
        ("rel1", 0.2),
        ("rel4", 0.4),
        ("pedalD1", 0.1),
        ("pedalD2", 0.1),
        ("pedalU1", 0.3),
    ] {
        let mono = burst(2_400, 0.2, amp, 0, 0.0);
        // Left and right differ, so the mono mix is a real mix.
        let stereo: Vec<f32> = mono.iter().flat_map(|&s| [s, 0.5 * s]).collect();
        wav_writer::write_wav_f32(&notes.join(format!("{file}.wav")), 2, RATE, &stereo).unwrap();
    }
    let text = REGIONS.replace(".flac", ".wav");
    (notes, sfz(dir, &text))
}

#[test]
fn built_noises_are_mono_files_with_the_sfz_level_in_the_gain() {
    let dir = TestDir::new("piano_noises_build");
    let (notes, sfz) = source(&dir);
    let out = dir.join("out");
    std::fs::create_dir_all(&out).unwrap();
    let built = build(
        &read_regions(&sfz).unwrap(),
        "sfz",
        &notes,
        &[21, 24],
        &out,
        Codec::Wav,
        RATE,
    )
    .unwrap()
    .unwrap();
    let n = &built.noises;
    assert_eq!(n.sample_rate, RATE);
    assert_eq!(
        n.release.iter().map(|r| r.midi).collect::<Vec<_>>(),
        vec![21, 24]
    );
    assert_eq!((n.pedal_down.len(), n.pedal_up.len()), (2, 1));
    for s in n
        .release
        .iter()
        .map(|r| &r.sample)
        .chain(&n.pedal_down)
        .chain(&n.pedal_up)
    {
        let d = audio_decode::decode_mono_or_stereo(&out.join(&s.file)).unwrap();
        assert_eq!(d.channels, 1, "{}", s.file);
        assert_eq!(d.samples.len() as u64, s.frames);
        let peak = d.samples.iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!(
            (peak - 0.891).abs() < 0.01,
            "peak-normalised to -1 dBFS: {peak}"
        );
    }
    // The stored gain restores the recorded level and applies the SFZ's volume: rel4 was
    // recorded at 0.4 (left; right half of it, so the mono mix is 0.3) and plays at -37 dB.
    let rel4 = &n.release[1].sample;
    let d = audio_decode::decode_mono_or_stereo(&out.join(&rel4.file)).unwrap();
    let played = d.samples.iter().fold(0.0f32, |m, x| m.max(x.abs())) * rel4.gain;
    let want = 0.3 * 10f32.powf(-37.0 / 20.0);
    assert!((played / want - 1.0).abs() < 0.2, "{played} vs {want}");
    assert!(built
        .log
        .iter()
        .any(|l| l.contains("rel4.wav") && l.contains("-37.0 dB")));
}

#[test]
fn a_key_with_no_release_region_fails_naming_the_key() {
    let dir = TestDir::new("piano_noises_missing");
    let (notes, sfz) = source(&dir);
    let out = dir.join("out");
    std::fs::create_dir_all(&out).unwrap();
    let err = build(
        &read_regions(&sfz).unwrap(),
        "sfz",
        &notes,
        &[21, 27],
        &out,
        Codec::Wav,
        RATE,
    )
    .err()
    .unwrap();
    assert!(err.contains("key 27"), "{err}");
}

#[test]
fn an_sfz_without_noise_regions_builds_none() {
    let dir = TestDir::new("piano_noises_none");
    let (notes, _) = source(&dir);
    let plain = sfz(&dir, "<region> sample=021_A0v01.wav lokey=21 hikey=21\n");
    let out = dir.join("out");
    std::fs::create_dir_all(&out).unwrap();
    assert!(build(
        &read_regions(&plain).unwrap(),
        "sfz",
        &notes,
        &[21],
        &out,
        Codec::Wav,
        RATE
    )
    .unwrap()
    .is_none());
}

pub(crate) fn grand_with_noises(dir: &TestDir) -> std::path::PathBuf {
    let set = dir.join("grand");
    std::fs::create_dir_all(&set).unwrap();
    let sample = |file: &str, gain: f32| {
        // A real file: a set that borrows from this grand is measured by loading it.
        wav_writer::write_wav_f32(&set.join(file), 1, RATE, &[0.1; 100]).unwrap();
        NoiseSample {
            file: file.to_string(),
            frames: 100,
            gain,
        }
    };
    let manifest = Manifest {
        version: VERSION,
        name: "grand".into(),
        kind: SetKind::Grand,
        sample_rate: RATE,
        channels: 2,
        codec: "vorbis".into(),
        pre_roll_frames: 96,
        layers: vec![piano_core::manifest::Layer {
            source_layer: 0,
            level_db: -20.0,
            velocity_centre: 60,
        }],
        roots: vec![piano_core::manifest::Root {
            midi: 21,
            cents: 0.0,
            settled: None,
            samples: vec![piano_core::manifest::Sample::new(
                "m021_l0.ogg".into(),
                100,
                1.0,
                None,
                None,
            )],
        }],
        noises: Some(Noises {
            sample_rate: RATE,
            release: vec![ReleaseNoise {
                midi: 21,
                sample: sample("n_rel021.ogg", 0.01),
            }],
            pedal_down: vec![sample("n_down1.ogg", 0.02)],
            pedal_up: vec![sample("n_up1.ogg", 0.04)],
        }),
    };
    manifest.write(&set.join("manifest.json")).unwrap();
    set
}

#[test]
fn borrowed_noises_are_copied_into_the_set_six_decibels_lower() {
    let dir = TestDir::new("piano_noises_borrow");
    let from = grand_with_noises(&dir);
    let out = dir.join("electric");
    std::fs::create_dir_all(&out).unwrap();
    let n = borrow(&from, &out, -6.0).unwrap();
    let factor = 10f32.powf(-6.0 / 20.0);
    assert!((n.release[0].sample.gain - 0.01 * factor).abs() < 1e-7);
    assert!((n.pedal_down[0].gain - 0.02 * factor).abs() < 1e-7);
    assert!((n.pedal_up[0].gain - 0.04 * factor).abs() < 1e-7);
    for f in ["n_rel021.ogg", "n_down1.ogg", "n_up1.ogg"] {
        assert_eq!(
            std::fs::read(out.join(f)).unwrap(),
            std::fs::read(from.join(f)).unwrap()
        );
    }
    assert_eq!(n.sample_rate, RATE);
}

#[test]
fn borrowing_from_a_set_without_noises_fails_naming_the_folder() {
    let dir = TestDir::new("piano_noises_borrow_none");
    let from = grand_with_noises(&dir);
    let mut m = Manifest::read(&from.join("manifest.json")).unwrap();
    m.noises = None;
    m.write(&from.join("manifest.json")).unwrap();
    let err = borrow(&from, &dir.join("out"), -6.0).unwrap_err();
    assert!(err.contains("grand") && err.contains("no noises"), "{err}");
}

#[test]
fn noise_files_found_by_name_give_a_release_per_key_and_the_pedal_takes() {
    let dir = TestDir::new("piano_noises_named");
    for (folder, name) in [
        ("Rel", "r_A-1.wav"),
        ("Rel", "r_C#0.wav"),
        ("Rel", "readme.txt"),
        ("On", "d1.wav"),
        ("On", "d0.wav"),
        ("Off", "u0.wav"),
    ] {
        std::fs::create_dir_all(dir.join(folder)).unwrap();
        std::fs::write(dir.join(folder).join(name), b"x").unwrap();
    }
    let found = regions_from_files(
        &dir.join("."),
        "Rel/r_{note}.wav",
        1,
        Some("On"),
        Some("Off"),
    )
    .unwrap();
    assert_eq!(
        found.release,
        vec![
            (
                21,
                Region {
                    file: "Rel/r_A-1.wav".into(),
                    db: 0.0
                }
            ),
            (
                25,
                Region {
                    file: "Rel/r_C#0.wav".into(),
                    db: 0.0
                }
            ),
        ]
    );
    let files = |v: &[Region]| v.iter().map(|r| r.file.clone()).collect::<Vec<_>>();
    assert_eq!(files(&found.pedal_down), vec!["On/d0.wav", "On/d1.wav"]);
    assert_eq!(files(&found.pedal_up), vec!["Off/u0.wav"]);
}

#[test]
fn a_release_take_under_the_silent_floor_is_left_out_and_logged() {
    let dir = TestDir::new("piano_noises_silent");
    // Rms of a uniform burst is its amplitude over root three: -10 dBFS and -80 dBFS.
    let write = |name: &str, amp: f32| {
        let mono = burst(2_000, 0.3, amp, 0, 0.0);
        let stereo: Vec<f32> = mono.iter().flat_map(|s| [*s, *s]).collect();
        wav_writer::write_wav_f32(&dir.join(name), 2, RATE, &stereo).unwrap();
    };
    write("loud.wav", 0.5);
    write("faint.wav", 0.000_17);
    let region = |file: &str| Region {
        file: file.into(),
        db: 0.0,
    };
    let regions = Regions {
        release: vec![(21, region("loud.wav")), (23, region("faint.wav"))],
        ..Default::default()
    };
    let out = dir.join("out");
    std::fs::create_dir_all(&out).unwrap();
    let built = build(
        &regions,
        "files",
        dir.path(),
        &[21, 23],
        &out,
        Codec::Wav,
        RATE,
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        built
            .noises
            .release
            .iter()
            .map(|r| r.midi)
            .collect::<Vec<_>>(),
        vec![21]
    );
    assert!(built
        .log
        .iter()
        .any(|l| l.contains("faint.wav") && l.contains("left out")));
}

#[test]
fn voicing_moves_the_release_and_the_pedal_noises_by_their_own_decibels() {
    let region = |file: &str, db: f32| Region {
        file: file.into(),
        db,
    };
    let mut regions = Regions {
        release: vec![(21, region("r", -3.0))],
        pedal_down: vec![region("d", 0.0)],
        pedal_up: vec![region("u", 1.0)],
        onset: None,
    };
    regions.voice(-2.5, -10.0);
    assert_eq!(regions.release[0].1.db, -5.5);
    assert_eq!(regions.pedal_down[0].db, -10.0);
    assert_eq!(regions.pedal_up[0].db, -9.0);
}
