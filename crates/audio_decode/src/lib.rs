//! Decodes audio files through `symphonia` (WAV, AIFF, FLAC, MP3, AAC/MP4,
//! Ogg Vorbis), for the app and the bundled Sampler and Drum Kit.
//!
//! - `AudioFileDecoder` decodes a packet at a time: `next_chunk` hands
//!   back interleaved stereo (the app's preview, waveform overview and
//!   sample import), `next_packet` the packet as decoded.
//! - `decode_audio_file` runs it to the end as stereo;
//!   `decode_mono_or_stereo` keeps a mono file mono (the plugins' sample
//!   loads).
//!
//! Every file is foreign input: a truncated trailing packet ends the
//! decode with what came before it, a single bad packet mid-stream is
//! skipped, a file that yields no audio is an error, never an empty
//! result, and a NaN or infinite sample decodes as silence (counted), so
//! it can't latch every recursive filter and level follower downstream.

mod fmt_trim;

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use symphonia::core::audio::SampleBuffer;
use symphonia::core::errors::Error as SymphoniaError;

/// The extensions of the files this crate decodes, lower case: what a file picker offers as
/// audio. Each needs its `symphonia` feature in `Cargo.toml` (WAV, FLAC and Ogg Vorbis are
/// defaults; `aiff`, `mp3`, `aac` for ADTS `.aac`, `isomp4` for `.m4a`).
pub const AUDIO_EXTENSIONS: &[&str] = &["wav", "aiff", "aif", "flac", "mp3", "m4a", "aac", "ogg"];

/// Whether `path`'s extension is one of [`AUDIO_EXTENSIONS`], in any case. The extension
/// only: the file is never opened, so a mislabelled file still fails at decode.
pub fn has_audio_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| AUDIO_EXTENSIONS.iter().any(|a| ext.eq_ignore_ascii_case(a)))
}

/// Runs a `symphonia` call that may panic on a crafted file (a 0 Hz WAV header panics in
/// `TimeBase::new`) and turns the panic into an error.
fn guarded<T>(op: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(op))
        .unwrap_or_else(|_| Err("the audio decoder failed on this file".to_string()))
}

/// One decoded packet, interleaved at the file's own channel count.
pub struct Packet<'a> {
    pub samples: &'a [f32],
    /// At least 1.
    pub channels: usize,
    pub sample_rate: u32,
}

/// An open audio file being decoded a packet at a time, at the file's own
/// rate.
pub struct AudioFileDecoder {
    format: Box<dyn symphonia::core::formats::FormatReader>,
    decoder: Box<dyn symphonia::core::codecs::Decoder>,
    track_id: u32,
    /// Known once the first packet has decoded (a container may not say
    /// up front); `sample_rate()` falls back to the track's own header.
    sample_rate: Option<u32>,
    header_sample_rate: Option<u32>,
    /// Same two-stage shape as `sample_rate`/`header_sample_rate`:
    /// `channels()` is the source track's real channel count (not the
    /// 2-channel shape `next_chunk` always hands back), so a caller can
    /// tell whether a file is mono.
    channels: Option<u16>,
    header_channels: Option<u16>,
    /// The container's own frame count, when it says one up front (WAV/
    /// AIFF/MP4 do; a plain MP3/OGG stream usually doesn't) -- lets a
    /// caller get a file's duration without decoding it at all.
    frame_count: Option<u64>,
    /// Frames handed out so far: decoding stops at `frame_count`, since a
    /// Vorbis stream's last packet decodes whole, past the length its
    /// final granule position declares (a 635-frame tail on a loop).
    frames_out: u64,
    /// Invalid samples (`silence_invalid`) replaced with silence so far.
    invalid_samples: u64,
}

impl AudioFileDecoder {
    pub fn open(path: &Path) -> Result<Self, String> {
        guarded(|| Self::open_unguarded(path))
    }

    fn open_unguarded(path: &Path) -> Result<Self, String> {
        use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
        use symphonia::core::formats::FormatOptions;
        use symphonia::core::io::MediaSourceStream;
        use symphonia::core::meta::MetadataOptions;
        use symphonia::core::probe::Hint;

        let mss = MediaSourceStream::new(fmt_trim::open(path)?, Default::default());

        let mut hint = Hint::new();
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            hint.with_extension(ext);
        }

        // Gapless: trims an encoder's delay and padding (MP3's 1105
        // samples), so a re-imported export starts and ends where it did.
        let format_options = FormatOptions {
            enable_gapless: true,
            ..Default::default()
        };
        let probed = symphonia::default::get_probe()
            .format(&hint, mss, &format_options, &MetadataOptions::default())
            .map_err(|e| format!("unrecognized audio format: {e}"))?;
        let format = probed.format;

        let track = format
            .tracks()
            .iter()
            .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
            .ok_or("no supported audio track found in this file")?;
        let track_id = track.id;
        let header_sample_rate = track.codec_params.sample_rate;
        if header_sample_rate == Some(0) {
            return Err("the file says its sample rate is 0 Hz".to_string());
        }
        let header_channels = track.codec_params.channels.map(|c| c.count() as u16);
        let frame_count = track.codec_params.n_frames;
        let decoder = symphonia::default::get_codecs()
            .make(&track.codec_params, &DecoderOptions::default())
            .map_err(|e| e.to_string())?;
        Ok(Self {
            format,
            decoder,
            track_id,
            sample_rate: None,
            header_sample_rate,
            channels: None,
            header_channels,
            frame_count,
            frames_out: 0,
            invalid_samples: 0,
        })
    }

    /// The file's own rate, once known (see the field's doc comment).
    pub fn sample_rate(&self) -> Option<u32> {
        self.sample_rate.or(self.header_sample_rate)
    }

    /// The file's own channel count, once known (see the field's doc
    /// comment) -- 1 for mono, 2+ for anything `next_chunk` reduces to
    /// stereo.
    pub fn channels(&self) -> Option<u16> {
        self.channels.or(self.header_channels)
    }

    /// The container's own reported frame count, if it has one (see the
    /// field's doc comment); `None` when only a full decode would know.
    pub fn frame_count(&self) -> Option<u64> {
        self.frame_count
    }

    /// How many invalid samples (NaN, infinite or absurdly large) have decoded as silence so far.
    pub fn invalid_samples(&self) -> u64 {
        self.invalid_samples
    }

    /// Decodes the next packet of the track and hands it to `visit`;
    /// `Ok(None)` at the end of the file.
    pub fn next_packet<R>(
        &mut self,
        visit: impl FnOnce(Packet<'_>) -> R,
    ) -> Result<Option<R>, String> {
        loop {
            if self.frame_count.is_some_and(|n| self.frames_out >= n) {
                return Ok(None);
            }
            let packet = match guarded(|| Ok(self.format.next_packet()))? {
                Ok(p) => p,
                // A truncated trailing packet and a clean end of stream
                // both surface as an IO error; keep what was decoded.
                Err(SymphoniaError::IoError(_)) => return Ok(None),
                Err(e) => return Err(e.to_string()),
            };
            if packet.track_id() != self.track_id {
                continue;
            }
            let decoder = &mut self.decoder;
            let decoded = match guarded(|| Ok(decoder.decode(&packet)))? {
                Ok(d) => d,
                // A single bad packet mid-stream shouldn't sink an
                // otherwise-decodable file.
                Err(SymphoniaError::DecodeError(_)) => continue,
                Err(e) => return Err(e.to_string()),
            };
            let spec = *decoded.spec();
            self.sample_rate.get_or_insert(spec.rate);
            self.channels.get_or_insert(spec.channels.count() as u16);
            let mut sample_buf = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
            sample_buf.copy_interleaved_ref(decoded);
            self.invalid_samples += silence_invalid(sample_buf.samples_mut());
            let channels = spec.channels.count().max(1);
            let mut frames = sample_buf.samples().len() / channels;
            if let Some(n) = self.frame_count {
                frames = frames.min(n.saturating_sub(self.frames_out) as usize);
            }
            self.frames_out += frames as u64;
            return Ok(Some(visit(Packet {
                samples: &sample_buf.samples()[..frames * channels],
                channels,
                sample_rate: spec.rate,
            })));
        }
    }

    /// The next packet's worth of interleaved stereo frames (mono
    /// duplicated, channels past the second dropped); `Ok(None)` at the
    /// end of the file.
    pub fn next_chunk(&mut self) -> Result<Option<Vec<f32>>, String> {
        self.next_packet(|packet| {
            let channels = packet.channels;
            let mut stereo = Vec::with_capacity(packet.samples.len() / channels * 2);
            for frame in packet.samples.chunks(channels) {
                let (l, r) = if channels == 1 {
                    (frame[0], frame[0])
                } else {
                    (frame[0], frame[1])
                };
                stereo.push(l);
                stereo.push(r);
            }
            stereo
        })
    }
}

/// The largest magnitude a sample may have: +120 dBFS. A finite 1e38 from a corrupt float
/// file overflows in any sum the engine makes of it, so it is as invalid as a NaN
/// (the engine's own check of what plugins write uses the same bound).
pub const MAX_SAMPLE_MAGNITUDE: f32 = 1.0e6;

/// Zeroes every sample that is NaN, infinite or above `MAX_SAMPLE_MAGNITUDE`; returns how
/// many.
fn silence_invalid(samples: &mut [f32]) -> u64 {
    let mut count = 0;
    for s in samples
        .iter_mut()
        .filter(|s| !s.is_finite() || s.abs() > MAX_SAMPLE_MAGNITUDE)
    {
        *s = 0.0;
        count += 1;
    }
    count
}

/// Decodes a whole file to interleaved stereo at its native rate.
pub fn decode_audio_file(path: &Path) -> Result<DecodedAudio, String> {
    decode_audio_file_cancellable(path, None)
}

/// `decode_audio_file` that gives up (with `DECODE_CANCELLED`) as soon as
/// `cancel` reads true between packets, so a background decode the user
/// no longer wants stops within one packet.
pub fn decode_audio_file_cancellable(
    path: &Path,
    cancel: Option<&AtomicBool>,
) -> Result<DecodedAudio, String> {
    stereo_up_to(path, cancel, MAX_DECODED_SAMPLES)
}

/// The most samples a whole-file decode of a small file holds, 2 GB of them: a
/// small FLAC of constant frames decodes to tens of gigabytes.
const MAX_DECODED_SAMPLES: usize = (2 << 30) / std::mem::size_of::<f32>();

/// `least`, or the file's length in bytes when that is more: PCM of 16 bits or
/// finer never decodes to more samples than it has bytes, so no take is refused.
fn limit_for(path: &Path, least: usize) -> usize {
    let bytes = std::fs::metadata(path).map_or(0, |m| m.len());
    least.max(usize::try_from(bytes).unwrap_or(usize::MAX))
}

fn within_limit(samples: usize, limit: usize) -> Result<(), String> {
    if samples > limit {
        return Err("longer than Slimphonic reads at once".to_string());
    }
    Ok(())
}

fn stereo_up_to(
    path: &Path,
    cancel: Option<&AtomicBool>,
    limit: usize,
) -> Result<DecodedAudio, String> {
    let limit = limit_for(path, limit);
    let mut decoder = AudioFileDecoder::open(path)?;
    let mut stereo_src: Vec<f32> = Vec::new();
    while let Some(chunk) = decoder.next_chunk()? {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return Err(DECODE_CANCELLED.to_string());
        }
        within_limit(stereo_src.len() + chunk.len(), limit)?;
        stereo_src.extend_from_slice(&chunk);
    }
    let src_rate = decoder
        .sample_rate()
        .ok_or("file contained no decodable audio")?;
    if stereo_src.is_empty() {
        return Err(NO_AUDIO_DATA.to_string());
    }
    Ok(DecodedAudio {
        channels: 2,
        sample_rate: src_rate,
        samples: stereo_src,
        invalid_samples: decoder.invalid_samples(),
    })
}

/// A decode that produced a rate but not one sample is an error, never a
/// zero-length sample.
const NO_AUDIO_DATA: &str = "file contained no audio data";

/// The error text a cancelled decode returns; callers that cancelled on
/// purpose match on it to stay quiet.
pub const DECODE_CANCELLED: &str = "decode cancelled";

/// A whole decoded file.
#[derive(Debug)]
pub struct DecodedAudio {
    /// 1 or 2 (always 2 from `decode_audio_file`).
    pub channels: u16,
    pub sample_rate: u32,
    /// Interleaved at `channels`; never empty from `decode_mono_or_stereo`.
    pub samples: Vec<f32>,
    /// Samples that were NaN, infinite or above `MAX_SAMPLE_MAGNITUDE`, decoded as silence.
    pub invalid_samples: u64,
}

/// Decodes a whole file keeping a mono file mono; 3+ channels keep only
/// the first two. The rate is the decoded audio's own (never just the
/// header's), and a file that decodes to no samples at all is an error.
pub fn decode_mono_or_stereo(path: &Path) -> Result<DecodedAudio, String> {
    mono_or_stereo_up_to(path, MAX_DECODED_SAMPLES)
}

fn mono_or_stereo_up_to(path: &Path, limit: usize) -> Result<DecodedAudio, String> {
    let limit = limit_for(path, limit);
    let mut decoder = AudioFileDecoder::open(path)?;
    let mut interleaved: Vec<f32> = Vec::new();
    let mut src_rate: Option<u32> = None;
    // Decided by the first packet; a later packet in another layout would
    // mix layouts in one buffer, so it ends the decode with an error.
    let mut channels: Option<usize> = None;
    let mut layout_changed = false;
    while decoder
        .next_packet(|packet| {
            src_rate.get_or_insert(packet.sample_rate);
            let packet_channels = packet.channels.clamp(1, 2);
            if *channels.get_or_insert(packet_channels) != packet_channels {
                layout_changed = true;
                return;
            }
            for frame in packet.samples.chunks(packet.channels) {
                if packet_channels == 1 {
                    interleaved.push(frame[0]);
                } else {
                    interleaved.push(frame[0]);
                    interleaved.push(frame[1]);
                }
            }
        })?
        .is_some()
    {
        within_limit(interleaved.len(), limit)?;
    }

    if layout_changed {
        return Err("file changes its channel layout mid-stream".to_string());
    }
    let src_rate = src_rate.ok_or("file contained no decodable audio")?;
    // `src_rate` alone doesn't guarantee `interleaved` is non-empty: a
    // decoded packet with a real spec but zero samples sets the rate and
    // leaves nothing, which would otherwise load silently as a zero-length
    // sample.
    if interleaved.is_empty() {
        return Err(NO_AUDIO_DATA.to_string());
    }
    Ok(DecodedAudio {
        channels: channels.unwrap_or(1) as u16,
        sample_rate: src_rate,
        samples: interleaved,
        invalid_samples: decoder.invalid_samples(),
    })
}

#[cfg(test)]
mod golden_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use test_tmp::TestDir;

    fn fixture(name: &str) -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../test_fixtures")
            .join(name)
    }

    #[test]
    fn every_fixture_decodes_to_real_audio() {
        for name in [
            "tone.wav",
            "tone.aiff",
            "tone.flac",
            "tone.mp3",
            "tone.ogg",
            "tone.m4a",
        ] {
            let decoded = decode_audio_file(&fixture(name)).unwrap();
            let (stereo, rate) = (decoded.samples, decoded.sample_rate);
            assert_eq!(rate, 44_100, "{name}");
            assert!(stereo.iter().any(|s| s.abs() > 0.1), "{name}: silence");
            let mono = decode_mono_or_stereo(&fixture(name)).unwrap();
            assert_eq!(mono.channels, 1, "{name} is a mono file");
            assert_eq!(mono.samples.len() * 2, stereo.len(), "{name}");
        }
    }

    /// Each listed extension, in upper case, decodes a fixture of its format copied under it,
    /// so the extension's hint reaches a registered reader.
    #[test]
    fn every_listed_extension_decodes_a_fixture_named_with_it() {
        let dir = TestDir::new("audio_decode_ext");
        for ext in AUDIO_EXTENSIONS {
            let source = match *ext {
                "wav" => "tone.wav",
                "aiff" | "aif" => "tone.aiff",
                "flac" => "tone.flac",
                "mp3" => "tone.mp3",
                "m4a" => "tone.m4a",
                "ogg" => "tone.ogg",
                // No ADTS fixture: the `aac` feature registers symphonia's ADTS reader for it.
                "aac" => continue,
                other => panic!("{other} is listed but has no fixture here"),
            };
            let copy = dir.join(format!("tone.{}", ext.to_uppercase()));
            std::fs::copy(fixture(source), &copy).unwrap();
            assert!(has_audio_extension(&copy), "{ext}");
            let decoded = decode_audio_file(&copy).unwrap();
            assert!(decoded.samples.iter().any(|s| s.abs() > 0.1), "{ext}");
        }
    }

    #[test]
    fn a_path_with_no_listed_extension_is_not_audio() {
        for name in ["kit.sfz", "riff.mid", "tone", ".wav", "notes.wav.txt"] {
            assert!(!has_audio_extension(Path::new(name)), "{name}");
        }
        assert!(has_audio_extension(Path::new("a/Kick.WaV")));
    }

    #[test]
    fn a_wav_header_saying_0_hz_is_an_error_not_a_panic() {
        let dir = TestDir::new("audio_decode");
        let path = dir.join("zero_rate.wav");
        wav_writer::write_wav_f32(&path, 1, 44_100, &[0.5; 64]).unwrap();
        let mut bytes = std::fs::read(&path).unwrap();
        // The fmt chunk's sample rate sits at byte 24 of a canonical header.
        assert_eq!(&bytes[12..16], b"fmt ");
        bytes[24..28].copy_from_slice(&0u32.to_le_bytes());
        std::fs::write(&path, &bytes).unwrap();
        assert!(decode_audio_file(&path).is_err());
        assert!(decode_mono_or_stereo(&path).is_err());
    }

    #[test]
    fn a_stereo_file_stays_stereo_and_three_channels_keep_the_first_two() {
        let dir = TestDir::new("audio_decode");
        let frames: Vec<f32> = (0..300).map(|i| i as f32 / 1000.0).collect();
        let stereo = dir.join("stereo.wav");
        wav_writer::write_wav_f32(&stereo, 2, 48_000, &frames).unwrap();
        let d = decode_mono_or_stereo(&stereo).unwrap();
        assert_eq!((d.channels, d.sample_rate), (2, 48_000));
        assert_eq!(d.samples, frames);
        assert_eq!(decode_audio_file(&stereo).unwrap().samples, frames);

        let three = dir.join("three.wav");
        wav_writer::write_wav_f32(&three, 3, 48_000, &frames).unwrap();
        let kept: Vec<f32> = frames.chunks(3).flat_map(|f| [f[0], f[1]]).collect();
        let d = decode_mono_or_stereo(&three).unwrap();
        assert_eq!(d.channels, 2);
        assert_eq!(d.samples, kept);
        assert_eq!(decode_audio_file(&three).unwrap().samples, kept);
    }

    #[test]
    fn a_file_with_no_audio_is_an_error() {
        let dir = TestDir::new("audio_decode");
        let empty = dir.join("empty.wav");
        wav_writer::write_wav_f32(&empty, 2, 48_000, &[]).unwrap();
        assert!(decode_mono_or_stereo(&empty).is_err());
        assert!(decode_audio_file(&empty).is_err());
        let junk = dir.join("junk.wav");
        std::fs::write(&junk, b"not audio at all").unwrap();
        assert!(decode_mono_or_stereo(&junk).is_err());
        assert!(decode_audio_file(&junk).is_err());
    }

    #[test]
    fn a_truncated_file_keeps_what_decoded() {
        let dir = TestDir::new("audio_decode");
        let frames: Vec<f32> = (0..20_000).map(|i| (i as f32 * 0.001).sin()).collect();
        let path = dir.join("truncated.wav");
        wav_writer::write_wav_f32(&path, 2, 48_000, &frames).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        std::fs::write(&path, &bytes[..bytes.len() / 2]).unwrap();
        let d = decode_mono_or_stereo(&path).unwrap();
        assert!(!d.samples.is_empty() && d.samples.len() < frames.len());
        assert_eq!(&d.samples[..], &frames[..d.samples.len()]);
    }

    #[test]
    fn invalid_samples_decode_as_silence() {
        let dir = TestDir::new("audio_decode");
        let frames = [0.5, f32::NAN, f32::INFINITY, -0.25, f32::NEG_INFINITY, 0.1];
        let path = dir.join("non_finite.wav");
        wav_writer::write_wav_f32(&path, 2, 48_000, &frames).unwrap();
        let expected = [0.5, 0.0, 0.0, -0.25, 0.0, 0.1];
        let d = decode_mono_or_stereo(&path).unwrap();
        assert_eq!((d.samples, d.invalid_samples), (expected.to_vec(), 3));
        let d = decode_audio_file(&path).unwrap();
        assert_eq!((d.samples, d.invalid_samples), (expected.to_vec(), 3));
    }

    #[test]
    fn a_whole_file_decode_stops_at_its_limit() {
        // A PCM file, longer in bytes than in samples, is read past any limit.
        let pcm = fixture("tone.wav");
        assert!(mono_or_stereo_up_to(&pcm, 1).is_ok());
        assert!(stereo_up_to(&pcm, None, 1).is_ok());

        let small = fixture("tone.ogg");
        let samples = decode_mono_or_stereo(&small).unwrap().samples.len();
        assert!(mono_or_stereo_up_to(&small, samples).is_ok());
        assert!(stereo_up_to(&small, None, 2 * samples).is_ok());
        for refused in [
            mono_or_stereo_up_to(&small, samples - 1),
            stereo_up_to(&small, None, 2 * samples - 1),
        ] {
            assert_eq!(refused.unwrap_err(), "longer than Slimphonic reads at once");
        }
    }

    #[test]
    fn a_set_cancel_flag_stops_the_decode() {
        let cancel = AtomicBool::new(true);
        assert_eq!(
            decode_audio_file_cancellable(&fixture("tone.wav"), Some(&cancel)).unwrap_err(),
            DECODE_CANCELLED
        );
    }
}
