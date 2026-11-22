use crate::cli::Args;
use crate::cut::Length;
use crate::encode::Codec;
use crate::set::build;
use piano_core::manifest::Manifest;
use test_tmp::TestDir;

const RATE: u32 = 16_000;

/// A synthetic source of two roots and six layers, named as the real one is.
fn source(dir: &TestDir) -> std::path::PathBuf {
    let src = dir.join("AccurateSalamander");
    std::fs::create_dir(&src).unwrap();
    for (note, freq) in [("A0", 27.5f32), ("C1", 32.7)] {
        for layer in 1..=6 {
            let amp = 0.05 * layer as f32;
            let samples: Vec<f32> = (0..RATE as usize * 2)
                .flat_map(|i| {
                    let t = i as f32 / RATE as f32;
                    let env = if i < 800 {
                        0.0
                    } else {
                        (-(t - 0.05) * 2.0).exp()
                    };
                    let v = amp * env * (2.0 * std::f32::consts::PI * freq * 8.0 * t).cos();
                    [v, v]
                })
                .collect();
            let path = src.join(format!("{note}v{layer}.wav"));
            wav_writer::write_wav_f32(&path, 2, RATE, &samples).unwrap();
        }
    }
    std::fs::write(src.join("notes.txt"), "not audio").unwrap();
    src
}

fn args(source: std::path::PathBuf, out: std::path::PathBuf, layers: usize) -> Args {
    Args {
        source,
        out,
        layers,
        length: Length::Short,
        codec: Codec::Wav,
        allow_in_repo: false,
    }
}

#[test]
fn a_built_set_has_the_chosen_layers_and_files_its_manifest_names() {
    let dir = TestDir::new("piano_set");
    let src = source(&dir);
    let before = std::fs::read_dir(&src).unwrap().count();
    let out = dir.join("out");
    let manifest = build(&args(src.clone(), out.clone(), 3)).unwrap();
    assert_eq!(
        manifest,
        Manifest::read(&out.join("manifest.json")).unwrap()
    );
    assert_eq!(manifest.layers.len(), 3);
    assert_eq!(
        manifest.roots.iter().map(|r| r.midi).collect::<Vec<_>>(),
        vec![21, 24]
    );
    // Loudest and softest of the six are always kept.
    let kept: Vec<u32> = manifest.layers.iter().map(|l| l.source_layer).collect();
    assert_eq!((kept[0], kept[2]), (0, 5));
    for sample in manifest.roots.iter().flat_map(|r| &r.samples) {
        let d = audio_decode::decode_mono_or_stereo(&out.join(&sample.file)).unwrap();
        assert_eq!(d.samples.len() as u64 / 2, sample.frames, "{}", sample.file);
    }
    assert_eq!(
        std::fs::read_dir(&src).unwrap().count(),
        before,
        "the source is read-only"
    );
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
