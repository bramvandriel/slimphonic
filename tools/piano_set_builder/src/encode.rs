//! Writes a cut note to a file in the chosen codec.

use std::io::BufWriter;
use std::num::{NonZeroU32, NonZeroU8};
use std::path::Path;
use vorbis_rs::{VorbisBitrateManagementStrategy, VorbisEncoderBuilder};

/// Frames per block handed to the Vorbis encoder (libvorbis suggests 1024).
const VORBIS_BLOCK: usize = 1024;
/// Every file of one build shares a stream serial: the same input encodes to the same bytes.
const STREAM_SERIAL: i32 = 1;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Codec {
    /// Quality-based VBR, `0.6` for q6.
    Vorbis(f32),
    Flac,
    Wav,
}

pub fn parse_codec(text: &str) -> Result<Codec, String> {
    match text {
        "vorbis:q6" => Ok(Codec::Vorbis(0.6)),
        "vorbis:q8" => Ok(Codec::Vorbis(0.8)),
        "flac" => Ok(Codec::Flac),
        "wav" => Ok(Codec::Wav),
        other => Err(format!(
            "--codec {other}: expected vorbis:q6, vorbis:q8, flac or wav"
        )),
    }
}

impl Codec {
    /// The name the manifest records.
    pub fn name(self) -> &'static str {
        match self {
            Codec::Vorbis(_) => "vorbis",
            Codec::Flac => "flac",
            Codec::Wav => "wav",
        }
    }

    fn extension(self) -> &'static str {
        match self {
            Codec::Vorbis(_) => "ogg",
            Codec::Flac => "flac",
            Codec::Wav => "wav",
        }
    }
}

/// Encodes `interleaved` to `<stem>.<extension>` and returns the file's name.
pub fn encode(
    stem: &Path,
    codec: Codec,
    channels: u16,
    rate: u32,
    interleaved: &[f32],
) -> Result<String, String> {
    let path = stem.with_extension(codec.extension());
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("an empty file name")?
        .to_string();
    let fail = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    match codec {
        Codec::Flac => {
            return Err("flac is not built: no FLAC writer among the dependencies".into())
        }
        Codec::Wav => {
            let pcm: Vec<i32> = interleaved
                .iter()
                .map(|s| (s.clamp(-1.0, 1.0) * 8_388_607.0).round() as i32)
                .collect();
            let tags = wav_writer::WavTags::default();
            wav_writer::write_wav_pcm(&path, channels, rate, 24, &pcm, &tags)
                .map_err(|e| fail(&e))?;
        }
        Codec::Vorbis(quality) => {
            let file = std::fs::File::create(&path).map_err(|e| fail(&e))?;
            let rate = NonZeroU32::new(rate).ok_or("a zero sample rate")?;
            let ch = NonZeroU8::new(channels as u8).ok_or("zero channels")?;
            let mut builder = VorbisEncoderBuilder::new_with_serial(
                rate,
                ch,
                BufWriter::new(file),
                STREAM_SERIAL,
            );
            builder.bitrate_management_strategy(VorbisBitrateManagementStrategy::QualityVbr {
                target_quality: quality,
            });
            let mut encoder = builder.build().map_err(|e| fail(&e))?;
            for block in interleaved.chunks(VORBIS_BLOCK * usize::from(channels)) {
                let planar: Vec<Vec<f32>> = (0..usize::from(channels))
                    .map(|c| block.chunks(usize::from(channels)).map(|f| f[c]).collect())
                    .collect();
                encoder.encode_audio_block(&planar).map_err(|e| fail(&e))?;
            }
            encoder.finish().map_err(|e| fail(&e))?;
        }
    }
    Ok(name)
}
