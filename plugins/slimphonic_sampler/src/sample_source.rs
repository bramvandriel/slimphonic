//! Where a Sampler sample comes from: the built-in default tone and decoding a file. Owns
//! neither the handoff to `process` (`sample_swap`) nor the path persisted in the state.

use sample_asset::SampleAsset;

// Default built-in tone, used until a real sample is loaded.

pub(crate) const DEFAULT_TONE_SAMPLE_RATE: u32 = 48_000;
pub(crate) const DEFAULT_TONE_HZ: f32 = 440.0;
pub(crate) const DEFAULT_TONE_SECONDS: f32 = 1.0;

pub(crate) fn build_default_tone_asset() -> SampleAsset {
    let n = (DEFAULT_TONE_SAMPLE_RATE as f32 * DEFAULT_TONE_SECONDS) as usize;
    let data: Vec<f32> = (0..n)
        .map(|i| {
            let t = i as f32 / DEFAULT_TONE_SAMPLE_RATE as f32;
            // A short fade-out so the one-shot doesn't end in a click.
            let fade_start = n - (DEFAULT_TONE_SAMPLE_RATE as usize / 20);
            let fade = if i > fade_start {
                1.0 - (i - fade_start) as f32 / (n - fade_start) as f32
            } else {
                1.0
            };
            (2.0 * std::f32::consts::PI * DEFAULT_TONE_HZ * t).sin() * 0.5 * fade
        })
        .collect();
    SampleAsset::new(1, DEFAULT_TONE_SAMPLE_RATE, data)
}

/// Loads any supported file, keeping mono mono (3+ channels keep the
/// first two): `audio_decode::decode_mono_or_stereo`, shared with the app.
pub(crate) fn load_audio_file(path: &str) -> Result<SampleAsset, String> {
    let decoded = audio_decode::decode_mono_or_stereo(std::path::Path::new(path))?;
    Ok(SampleAsset::new(
        decoded.channels,
        decoded.sample_rate,
        decoded.samples,
    ))
}
