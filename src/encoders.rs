//! Export's FLAC, MP3 and Ogg Vorbis encoders, compiled into the app on every system (WAV is
//! `wav_writer`'s). The only file that names the three encoder crates: `flac-codec` (Rust),
//! `mp3lame-encoder` (LAME) and `vorbis_rs` (libvorbis with the aoTuV and Lancer patches).
// LINUX-CHECK: export one song in all four formats: each file plays in another player and shows its title and artist.
// LINUX-CHECK: `flac -t` on a 24-bit FLAC export: it reports ok.
// LINUX-CHECK: `scripts/release.sh`, then install the `.deb` on a system without libsndfile: it installs, and an MP3 export plays.
// LINUX-CHECK: `nm -D` on the release binary: no `vorbis_`, `ogg_` or `lame_` symbol is listed.

use flac_codec::encode::{FlacSampleWriter, Options};
use mp3lame_encoder::{Bitrate, FlushGap, InterleavedPcm, MonoPcm, Quality, VbrMode};
use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::num::{NonZeroU32, NonZeroU8};
use std::path::Path;
use vorbis_rs::{VorbisBitrateManagementStrategy, VorbisEncoder, VorbisEncoderBuilder};
use wav_writer::WavTags;

/// What Export encodes beside WAV.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    Flac16,
    Flac24,
    Mp3Cbr320,
    Mp3V0,
    Mp3V2,
    OggQ8,
    OggQ5,
}

impl Encoding {
    pub fn extension(self) -> &'static str {
        match self {
            Encoding::Flac16 | Encoding::Flac24 => "flac",
            Encoding::Mp3Cbr320 | Encoding::Mp3V0 | Encoding::Mp3V2 => "mp3",
            Encoding::OggQ8 | Encoding::OggQ5 => "ogg",
        }
    }

    /// Integer depth the caller quantises to itself (FLAC); `None` for the
    /// lossy encoders, which take float.
    pub fn integer_bits(self) -> Option<u32> {
        match self {
            Encoding::Flac16 => Some(16),
            Encoding::Flac24 => Some(24),
            _ => None,
        }
    }
}

/// The tags that have a text: Vorbis comment name, ID3v2 frame, text.
fn filled(tags: &WavTags) -> impl Iterator<Item = (&'static str, &'static str, String)> {
    [
        ("TITLE", "TIT2", tags.title),
        ("ARTIST", "TPE1", tags.artist),
        ("SOFTWARE", "TSSE", tags.software),
    ]
    .map(|(comment, frame, text)| (comment, frame, text.unwrap_or("").replace('\0', "")))
    .into_iter()
    .filter(|(_, _, text)| !text.is_empty())
}

/// An ID3v2.3 block, empty without tags.
fn id3v2(tags: &WavTags) -> Vec<u8> {
    let mut frames = Vec::new();
    for (_, frame, text) in filled(tags) {
        // Encoding 1: UTF-16 with a byte order mark, any text fits.
        let mut body = vec![1u8, 0xFF, 0xFE];
        body.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        body.extend([0, 0]);
        frames.extend(frame.as_bytes());
        frames.extend((body.len() as u32).to_be_bytes());
        frames.extend([0, 0]);
        frames.extend(body);
    }
    if frames.is_empty() {
        return frames;
    }
    let mut block = b"ID3\x03\x00\x00".to_vec();
    // The size is written seven bits to a byte.
    block.extend([21, 14, 7, 0].map(|shift| (frames.len() >> shift) as u8 & 0x7F));
    block.extend(frames);
    block
}

type Out = BufWriter<File>;

/// An encoder writing its file. Dropping it without `finish` leaves a file the caller deletes.
pub enum Writer {
    Flac(Box<FlacSampleWriter<Out>>),
    Mp3(Mp3Writer),
    Ogg(Box<OggWriter>),
}

pub struct Mp3Writer {
    encoder: mp3lame_encoder::Encoder,
    out: Out,
    /// Where the audio starts: behind the ID3 block.
    audio_start: u64,
    encoded: Vec<u8>,
}

pub struct OggWriter {
    encoder: VorbisEncoder<Out>,
    planar: Vec<Vec<f32>>,
}

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

impl Writer {
    pub fn create(
        path: &Path,
        encoding: Encoding,
        rate: u32,
        channels: u16,
        tags: &WavTags,
    ) -> Result<Self> {
        let out = BufWriter::new(File::create(path)?);
        let channels = u8::try_from(channels)?;
        match encoding {
            Encoding::Flac16 => flac(out, 16, rate, channels, tags),
            Encoding::Flac24 => flac(out, 24, rate, channels, tags),
            Encoding::Mp3Cbr320 => mp3(out, None, rate, channels, tags),
            Encoding::Mp3V0 => mp3(out, Some(Quality::Best), rate, channels, tags),
            Encoding::Mp3V2 => mp3(out, Some(Quality::NearBest), rate, channels, tags),
            Encoding::OggQ8 => ogg(out, 0.8, rate, channels, tags),
            Encoding::OggQ5 => ogg(out, 0.5, rate, channels, tags),
        }
    }

    /// Interleaved floats (full scale 1.0), for the lossy encoders.
    pub fn write_float(&mut self, interleaved: &[f32]) -> Result<()> {
        // To libvorbis zero samples mean the end of the stream.
        if interleaved.is_empty() {
            return Ok(());
        }
        match self {
            Writer::Flac(_) => return Err("FLAC takes integers".into()),
            Writer::Mp3(mp3) => {
                let encoded = &mut mp3.encoded;
                encoded.clear();
                encoded.reserve(mp3lame_encoder::max_required_buffer_size(interleaved.len()));
                if mp3.encoder.num_channels() == 1 {
                    mp3.encoder.encode_to_vec(MonoPcm(interleaved), encoded)?;
                } else {
                    mp3.encoder
                        .encode_to_vec(InterleavedPcm(interleaved), encoded)?;
                }
                mp3.out.write_all(encoded)?;
            }
            Writer::Ogg(ogg) => {
                let channels = ogg.planar.len();
                for (c, lane) in ogg.planar.iter_mut().enumerate() {
                    lane.clear();
                    lane.extend(interleaved.iter().skip(c).step_by(channels));
                }
                ogg.encoder.encode_audio_block(&ogg.planar)?;
            }
        }
        Ok(())
    }

    /// Interleaved integers at the file's own depth (FLAC).
    pub fn write_int(&mut self, interleaved: &[i32]) -> Result<()> {
        match self {
            Writer::Flac(flac) => Ok(flac.write(interleaved)?),
            _ => Err("this encoder takes floats".into()),
        }
    }

    /// Writes what the encoder still holds and completes the header.
    pub fn finish(self) -> Result<()> {
        match self {
            Writer::Flac(flac) => flac.finalize()?,
            Writer::Mp3(mut mp3) => {
                // The room LAME's documentation asks for a flush.
                let mut tail = Vec::with_capacity(7200);
                // `FlushNoGap` would lose the end of the song.
                mp3.encoder.flush_to_vec::<FlushGap>(&mut tail)?;
                mp3.out.write_all(&tail)?;
                // LAME's first frame was an empty one of this size; the finished one holds the
                // length and the padding a player trims.
                let mut info = Vec::with_capacity(mp3.encoder.lame_tag_size());
                mp3.encoder
                    .lame_tag_encode_to_vec(&mut info)
                    .ok_or("LAME gave no info frame")?;
                mp3.out.seek(SeekFrom::Start(mp3.audio_start))?;
                mp3.out.write_all(&info)?;
                mp3.out.flush()?;
            }
            Writer::Ogg(ogg) => ogg.encoder.finish()?.flush()?,
        }
        Ok(())
    }
}

fn flac(out: Out, bits: u32, rate: u32, channels: u8, tags: &WavTags) -> Result<Writer> {
    let options = filled(tags).fold(Options::default(), |o, (name, _, text)| o.tag(name, text));
    let writer = FlacSampleWriter::new(out, options, rate, bits, channels, None)?;
    Ok(Writer::Flac(Box::new(writer)))
}

/// `vbr` is the variable bit rate's quality; `None` is a constant 320 kbps.
fn mp3(
    mut out: Out,
    vbr: Option<Quality>,
    rate: u32,
    channels: u8,
    tags: &WavTags,
) -> Result<Writer> {
    let mut lame = mp3lame_encoder::Builder::new().ok_or("LAME did not start")?;
    lame.set_num_channels(channels)?;
    lame.set_sample_rate(rate)?;
    // Without it LAME picks a lower rate for some settings.
    lame.set_output_sample_rate(NonZeroU32::new(rate))?;
    match vbr {
        None => lame.set_brate(Bitrate::Kbps320)?,
        Some(quality) => {
            lame.set_vbr_mode(VbrMode::Mtrh)?;
            lame.set_vbr_quality(quality)?;
        }
    }
    let encoder = lame.build()?;
    // Our own block: LAME's tag setters cut a text at 250 bytes.
    let id3 = id3v2(tags);
    out.write_all(&id3)?;
    Ok(Writer::Mp3(Mp3Writer {
        encoder,
        out,
        audio_start: id3.len() as u64,
        encoded: Vec::new(),
    }))
}

fn ogg(out: Out, quality: f32, rate: u32, channels: u8, tags: &WavTags) -> Result<Writer> {
    let rate = NonZeroU32::new(rate).ok_or("no sample rate")?;
    let lanes = NonZeroU8::new(channels).ok_or("no channels")?;
    // A fixed stream serial, so the same song gives the same file.
    let mut builder = VorbisEncoderBuilder::new_with_serial(rate, lanes, out, 1);
    builder.bitrate_management_strategy(VorbisBitrateManagementStrategy::QualityVbr {
        target_quality: quality,
    });
    for (name, _, value) in filled(tags) {
        builder.comment_tag(name, value)?;
    }
    Ok(Writer::Ogg(Box::new(OggWriter {
        encoder: builder.build()?,
        planar: vec![Vec::new(); channels.into()],
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use test_tmp::TestDir;

    const FRAMES: usize = 4096;

    /// `sample(n)` in both channels, the right one quieter, `FRAMES` long.
    fn stereo(sample: impl Fn(f64) -> f64) -> Vec<f32> {
        (0..FRAMES)
            .flat_map(|n| [1.0, 0.8].map(|gain| (gain * sample(n as f64)) as f32))
            .collect()
    }

    /// Fed in chunks with an empty one between them, as a rate converter can give.
    fn encode(path: &Path, encoding: Encoding, rate: u32, samples: &[f32]) -> Vec<i32> {
        let tags = WavTags {
            title: Some("é漢"),
            ..Default::default()
        };
        let mut writer = Writer::create(path, encoding, rate, 2, &tags).unwrap();
        let mut ints = Vec::new();
        let (head, tail) = samples.split_at(samples.len() / 4 * 2);
        for chunk in [head, &[], tail] {
            match encoding.integer_bits() {
                Some(bits) => {
                    let scale = 2f32.powi(bits as i32 - 1);
                    let from = ints.len();
                    ints.extend(chunk.iter().map(|x| (x * scale).min(scale - 1.0) as i32));
                    writer.write_int(&ints[from..]).unwrap();
                }
                None => writer.write_float(chunk).unwrap(),
            }
        }
        writer.finish().unwrap();
        ints
    }

    #[test]
    fn every_encoder_keeps_its_signal() {
        let dir = TestDir::new("encoders_keep_their_signal");
        let noise = std::cell::RefCell::new(xorshift::XorShift64Star::new(1));
        let tau = std::f64::consts::TAU;
        let tone = |n: f64, cycles: f64| (tau * cycles * n / FRAMES as f64).sin();
        let tones = stereo(|n| 0.2 * (tone(n, 20.0) + tone(n, 85.0) + tone(n, 300.0)));
        let signals = [
            ("tones", tones.clone()),
            // 20 Hz to 18 kHz at 48 kHz.
            (
                "sweep",
                stereo(|n| 0.5 * (tau * 0.25 * (900f64.powf(n / FRAMES as f64) - 1.0)).sin()),
            ),
            (
                "noise",
                stereo(|_| noise.borrow_mut().next_below(1 << 24) as f64 / (1 << 23) as f64 - 1.0),
            ),
            ("silence", stereo(|_| 0.0)),
            (
                "square",
                stereo(|n| if n % 2.0 == 0.0 { 1.0 } else { -1.0 }),
            ),
            ("one frame", vec![0.5, -1.0]),
        ];
        for encoding in [Encoding::Flac16, Encoding::Flac24] {
            let bits = encoding.integer_bits().unwrap();
            for ((name, samples), rate) in signals.iter().flat_map(|s| [(s, 48_000), (s, 192_000)])
            {
                let what = format!("{name}, {encoding:?} at {rate}");
                let path = dir.join("é漢.flac");
                let ints = encode(&path, encoding, rate, samples);
                let decoded = audio_decode::decode_audio_file(&path).unwrap();
                let scale = 2f32.powi(bits as i32 - 1);
                let back: Vec<i32> = decoded.samples.iter().map(|x| (x * scale) as i32).collect();
                assert!(back == ints && decoded.sample_rate == rate, "{what}");
                let pcm = ints.len() as u64 * u64::from(bits) / 8;
                let size = std::fs::metadata(&path).unwrap().len();
                assert!(size <= pcm + 8192, "{what}: {size} bytes, {pcm} as PCM");
            }
        }
        for (encoding, rate) in [
            (Encoding::Mp3Cbr320, 48_000),
            (Encoding::Mp3V0, 44_100),
            (Encoding::Mp3V2, 48_000),
            (Encoding::OggQ8, 192_000),
            (Encoding::OggQ5, 48_000),
        ] {
            let path = dir.join(format!("a.{}", encoding.extension()));
            encode(&path, encoding, rate, &tones);
            let decoded = audio_decode::decode_audio_file(&path).unwrap();
            assert_eq!(decoded.sample_rate, rate, "{encoding:?}");
            assert_eq!(decoded.samples.len(), tones.len(), "{encoding:?} at {rate}");
            let energy = |x: &mut dyn Iterator<Item = f32>| x.map(|v| v * v).sum::<f32>();
            let mut error = decoded.samples.iter().zip(&tones).map(|(a, b)| a - b);
            let error = energy(&mut error) / energy(&mut tones.iter().copied());
            assert!(error < 0.01, "{encoding:?} at {rate}: error {error}");
        }
    }

    #[test]
    fn an_mp3_has_one_id3_block_then_the_lame_frame() {
        let dir = TestDir::new("encoders_mp3_order");
        let path = dir.join("a.mp3");
        encode(&path, Encoding::Mp3V0, 48_000, &stereo(|_| 0.1));
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[..3], b"ID3");
        assert_eq!(bytes.windows(3).filter(|w| w == b"ID3").count(), 1);
        let size = bytes[6..10].iter().fold(0, |n, &b| n << 7 | b as usize);
        let audio = &bytes[10 + size..];
        assert_eq!(audio[0], 0xFF, "an MPEG frame follows the block");
        // The frame count LAME fills in only at the end: 4,096 frames, delay and padding.
        let xing = audio[..200].windows(4).position(|w| w == b"Xing").unwrap();
        let count = u32::from_be_bytes(audio[xing + 8..xing + 12].try_into().unwrap());
        assert!((4..=6).contains(&count), "{count} frames");
        assert!(audio[..400].windows(4).any(|w| w == b"LAME"));
    }
}
