use crate::encode::*;
use test_tmp::TestDir;

const RATE: u32 = 48_000;

/// One second of a stereo tone peaking at about -1 dBFS.
fn tone() -> Vec<f32> {
    (0..RATE as usize)
        .flat_map(|i| {
            let t = i as f32 / RATE as f32;
            let l = 0.89 * (2.0 * std::f32::consts::PI * 440.0 * t).sin();
            let r = 0.89 * (2.0 * std::f32::consts::PI * 660.0 * t).sin();
            [l, r]
        })
        .collect()
}

fn rms_db(samples: &[f32]) -> f32 {
    let mean = samples.iter().map(|s| (*s as f64).powi(2)).sum::<f64>() / samples.len() as f64;
    (10.0 * mean.log10()) as f32
}

fn round_trip(codec: Codec) -> (String, Vec<f32>) {
    let dir = TestDir::new("piano_encode");
    let name = encode(&dir.join("tone"), codec, 2, RATE, &tone()).unwrap();
    let decoded = audio_decode::decode_mono_or_stereo(&dir.join(&name)).unwrap();
    assert_eq!((decoded.channels, decoded.sample_rate), (2, RATE));
    (name, decoded.samples)
}

#[test]
fn a_wav_decodes_back_to_the_same_length_and_level() {
    let (name, back) = round_trip(Codec::Wav);
    assert_eq!(name, "tone.wav");
    assert_eq!(back.len(), tone().len());
    assert!((rms_db(&back) - rms_db(&tone())).abs() < 0.1);
}

#[test]
fn a_vorbis_file_decodes_back_to_the_same_length_and_level() {
    let (name, back) = round_trip(Codec::Vorbis(0.6));
    assert_eq!(name, "tone.ogg");
    assert_eq!(back.len(), tone().len());
    assert!((rms_db(&back) - rms_db(&tone())).abs() < 0.1);
}

#[test]
fn codec_names_parse_and_flac_is_not_built() {
    assert_eq!(parse_codec("vorbis:q6").unwrap(), Codec::Vorbis(0.6));
    assert_eq!(parse_codec("vorbis:q8").unwrap(), Codec::Vorbis(0.8));
    assert_eq!(parse_codec("wav").unwrap(), Codec::Wav);
    assert_eq!(parse_codec("flac").unwrap(), Codec::Flac);
    assert!(parse_codec("vorbis:q9").is_err());
    let dir = TestDir::new("piano_flac");
    let err = encode(&dir.join("tone"), Codec::Flac, 2, RATE, &tone()).unwrap_err();
    assert!(err.contains("flac") && err.contains("not built"), "{err}");
}
