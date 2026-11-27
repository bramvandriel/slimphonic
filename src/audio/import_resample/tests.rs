use super::*;

fn fixture(name: &str) -> String {
    concat!(env!("CARGO_MANIFEST_DIR"), "/test_fixtures/").to_string() + name
}

fn assert_decodes_to_real_audio(name: &str) {
    let buf = load_audio_file_resampled(Path::new(&fixture(name)), 48000)
        .unwrap_or_else(|e| panic!("{name} failed to decode: {e}"));
    assert!(buf.frames > 0, "{name}: decoded zero frames");
    let energy: f32 = buf.samples.iter().map(|s| s.abs()).sum();
    assert!(energy > 0.0, "{name}: decoded silence");
}

#[test]
fn decodes_wav() {
    assert_decodes_to_real_audio("tone.wav");
}
#[test]
fn decodes_flac() {
    assert_decodes_to_real_audio("tone.flac");
}
#[test]
fn decodes_mp3() {
    assert_decodes_to_real_audio("tone.mp3");
}
#[test]
fn decodes_ogg_vorbis() {
    assert_decodes_to_real_audio("tone.ogg");
}
#[test]
fn decodes_aac_m4a() {
    assert_decodes_to_real_audio("tone.m4a");
}
#[test]
fn decodes_aiff() {
    assert_decodes_to_real_audio("tone.aiff");
}

fn stereo_tone(freq_hz: f64, sample_rate: u32, frames: usize) -> Vec<f32> {
    (0..frames)
        .flat_map(|i| {
            let s =
                (2.0 * std::f64::consts::PI * freq_hz * i as f64 / sample_rate as f64).sin() as f32;
            [s, s]
        })
        .collect()
}

fn rms(buf: &[f32]) -> f32 {
    (buf.iter().map(|s| s * s).sum::<f32>() / buf.len().max(1) as f32).sqrt()
}

#[test]
fn downsampling_removes_content_above_the_target_nyquist_instead_of_aliasing() {
    // A 30kHz tone at 96kHz is inaudible; naively decimated to 48kHz
    // it would fold back to an audible 18kHz alias at full level.
    let above = stereo_tone(30_000.0, 96_000, 9600);
    let out = resample_stereo_sinc(&above, 96_000, 48_000);
    assert_eq!(out.len(), 4800 * 2);
    let interior = &out[1000..out.len() - 1000];
    assert!(
        rms(interior) < 0.02,
        "30kHz content should be removed, got rms {}",
        rms(interior)
    );
}

#[test]
fn resampling_preserves_an_in_band_tone_at_unity_gain() {
    let tone = stereo_tone(1_000.0, 44_100, 8820);
    let out = resample_stereo_sinc(&tone, 44_100, 48_000);
    assert_eq!(out.len(), 9600 * 2);
    let interior = &out[1000..out.len() - 1000];
    let expected = 1.0 / 2f32.sqrt();
    assert!(
        (rms(interior) - expected).abs() < 0.01,
        "1kHz tone should pass at unity, got rms {}",
        rms(interior)
    );
}

/// The chunked resampler behind `load_audio_file_resampled` and the
/// streamed preview must produce what the whole-buffer reference
/// does, whatever chunk size the input arrives in.
#[test]
fn streaming_resampler_matches_the_whole_buffer_reference() {
    let src_rate = 44_100u32;
    let frames = 8_000usize;
    let tone: Vec<f32> = (0..frames)
        .flat_map(|i| {
            let t = i as f32 / src_rate as f32;
            let l = (2.0 * std::f32::consts::PI * 1000.0 * t).sin();
            let r = (2.0 * std::f32::consts::PI * 330.0 * t).sin() * 0.5;
            [l, r]
        })
        .collect();
    let reference = resample_stereo_sinc(&tone, src_rate, 48_000);
    for chunk_frames in [1usize, 7, 1000, 4096, frames] {
        let mut streaming = StreamingResampler::new(src_rate, 48_000);
        let mut out = Vec::new();
        for chunk in tone.chunks(chunk_frames * 2) {
            streaming.push(chunk, &mut out);
        }
        streaming.finish(&mut out);
        assert_eq!(
            out.len(),
            reference.len(),
            "chunk={chunk_frames}: length differs"
        );
        let max_diff = out
            .iter()
            .zip(&reference)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        assert!(max_diff < 1e-4, "chunk={chunk_frames}: max diff {max_diff}");
    }
}

#[test]
fn a_user_load_names_the_file_and_counts_the_invalid_samples_it_silenced() {
    let path = std::env::temp_dir().join(format!(
        "slimphonic_test_non_finite_{}.wav",
        std::process::id()
    ));
    let interleaved = [0.5, f32::NAN, f32::INFINITY, -0.5, 1.0e30, 0.25];
    wav_writer::write_wav_f32(&path, 2, 44100, &interleaved).unwrap();
    let mut warnings = crate::load_safety::LoadWarnings::default();
    let buffer = load_audio_file_resampled_reporting(&path, 44100, &mut warnings).unwrap();
    assert_eq!(buffer.samples, [0.5, 0.0, 0.0, -0.5, 0.0, 0.25]);
    let message = warnings.into_status_message("Loaded x").unwrap();
    let name = path.file_name().unwrap().to_string_lossy();
    assert!(
        message.contains(&format!(
            "{name}: 3 invalid samples were replaced by silence."
        )),
        "{message}"
    );
    std::fs::remove_file(&path).ok();
}

#[test]
fn write_wav_f32_round_trips_through_decode_audio_file() {
    let path = std::env::temp_dir().join(format!(
        "slimphonic_test_write_wav_{}.wav",
        std::process::id()
    ));
    let interleaved: Vec<f32> = vec![0.0, 0.0, 0.5, -0.5, -1.0, 1.0, 0.25, -0.25];
    wav_writer::write_wav_f32(&path, 2, 44100, &interleaved).expect("write_wav_f32 failed");

    let decoded =
        audio_decode::decode_audio_file(&path).expect("decode_audio_file failed to read it back");
    let (decoded, sample_rate) = (decoded.samples, decoded.sample_rate);
    assert_eq!(sample_rate, 44100);
    assert_eq!(decoded.len(), interleaved.len());
    for (a, b) in decoded.iter().zip(interleaved.iter()) {
        assert!((a - b).abs() < 1e-6, "expected {b}, got {a}");
    }

    std::fs::remove_file(&path).ok();
}
