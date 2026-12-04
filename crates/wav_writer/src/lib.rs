//! Writes WAV files, 32-bit float and 16/24-bit integer PCM (with `LIST/INFO`
//! tags, for Export): the 44-byte header, a one-shot writer
//! (`write_wav_f32`), and `WavFile`, the crash-safe streaming writer the
//! app's take writer records through. Its
//! header is rewritten on each `flush_header`, so an unclean shutdown
//! mid-recording still leaves a playable file up to the last flush.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

/// Every header this crate writes is this long; sample data follows it.
pub const WAV_HEADER_LEN: u64 = 44;
const BITS_PER_SAMPLE: u16 = 32;
const FORMAT_IEEE_FLOAT: u16 = 3;
const FORMAT_PCM: u16 = 1;

/// The header for `data_bytes` bytes of interleaved f32 samples. A `u32`
/// size can't express a file past ~4 GB; the size fields clamp there
/// rather than wrap.
pub fn header_bytes(channels: u16, sample_rate: u32, data_bytes: u64) -> [u8; 44] {
    let block_align: u16 = channels * (BITS_PER_SAMPLE / 8);
    let byte_rate: u32 = sample_rate * block_align as u32;
    let riff_size = (36u64 + data_bytes).min(u32::MAX as u64) as u32;
    let data_size = data_bytes.min(u32::MAX as u64) as u32;

    let mut h = [0u8; 44];
    let mut at = 0;
    let mut put = |bytes: &[u8]| {
        h[at..at + bytes.len()].copy_from_slice(bytes);
        at += bytes.len();
    };
    put(b"RIFF");
    put(&riff_size.to_le_bytes());
    put(b"WAVE");
    put(b"fmt ");
    put(&16u32.to_le_bytes());
    put(&FORMAT_IEEE_FLOAT.to_le_bytes());
    put(&channels.to_le_bytes());
    put(&sample_rate.to_le_bytes());
    put(&byte_rate.to_le_bytes());
    put(&block_align.to_le_bytes());
    put(&BITS_PER_SAMPLE.to_le_bytes());
    put(b"data");
    put(&data_size.to_le_bytes());
    h
}

/// Writes `interleaved` (`channels` per frame) as a whole float WAV in
/// one go.
pub fn write_wav_f32(
    path: &Path,
    channels: u16,
    sample_rate: u32,
    interleaved: &[f32],
) -> std::io::Result<()> {
    let file = File::create(path)?;
    let mut w = std::io::BufWriter::new(file);
    w.write_all(&header_bytes(
        channels,
        sample_rate,
        interleaved.len() as u64 * 4,
    ))?;
    for &s in interleaved {
        w.write_all(&s.to_le_bytes())?;
    }
    w.flush()
}

/// Metadata for a `LIST/INFO` chunk: INAM (title), IART (artist) and ISFT
/// (the writing software). `None` and empty fields are left out.
#[derive(Clone, Copy, Debug, Default)]
pub struct WavTags<'a> {
    pub title: Option<&'a str>,
    pub artist: Option<&'a str>,
    pub software: Option<&'a str>,
}

impl WavTags<'_> {
    /// The whole `LIST` chunk, or nothing when there is no tag. Each
    /// string is NUL-terminated and padded to an even length (the pad is
    /// not in the sub-chunk's own size).
    fn list_chunk(&self) -> Vec<u8> {
        let mut body = b"INFO".to_vec();
        for (id, text) in [
            (b"INAM", self.title),
            (b"IART", self.artist),
            (b"ISFT", self.software),
        ] {
            let Some(text) = text.filter(|t| !t.is_empty()) else {
                continue;
            };
            // An embedded NUL would end the string early for a reader.
            let bytes: Vec<u8> = text.bytes().filter(|&b| b != 0).collect();
            body.extend_from_slice(id);
            body.extend_from_slice(&(bytes.len() as u32 + 1).to_le_bytes());
            body.extend_from_slice(&bytes);
            body.push(0);
            if (bytes.len() + 1) % 2 == 1 {
                body.push(0);
            }
        }
        if body.len() == 4 {
            return Vec::new();
        }
        let mut chunk = b"LIST".to_vec();
        chunk.extend_from_slice(&(body.len() as u32).to_le_bytes());
        chunk.extend_from_slice(&body);
        chunk
    }
}

/// The header of an integer PCM WAV (`bits` 16 or 24) with `tags`: RIFF,
/// `fmt `, the `LIST/INFO` chunk when there are tags, and the `data` chunk's
/// header. `data_bytes` is the sample data's length without its pad byte
/// (the file carries one after odd data); sizes clamp at 4 GB like
/// [`header_bytes`].
pub fn pcm_header_bytes(
    channels: u16,
    sample_rate: u32,
    bits: u16,
    data_bytes: u64,
    tags: &WavTags,
) -> Vec<u8> {
    assert!(bits == 16 || bits == 24, "PCM depth {bits}");
    tagged_header_bytes(FORMAT_PCM, channels, sample_rate, bits, data_bytes, tags)
}

/// [`pcm_header_bytes`] for any format tag; 32-bit float uses it for a
/// header with tags before `data` (symphonia ignores a `LIST` after it).
fn tagged_header_bytes(
    format: u16,
    channels: u16,
    sample_rate: u32,
    bits: u16,
    data_bytes: u64,
    tags: &WavTags,
) -> Vec<u8> {
    let block_align: u16 = channels * (bits / 8);
    let list = tags.list_chunk();
    let after_riff_size = 4 + 24 + list.len() as u64 + 8 + data_bytes + (data_bytes & 1);
    let mut h = Vec::with_capacity(44 + list.len());
    h.extend_from_slice(b"RIFF");
    h.extend_from_slice(&(after_riff_size.min(u32::MAX as u64) as u32).to_le_bytes());
    h.extend_from_slice(b"WAVEfmt ");
    h.extend_from_slice(&16u32.to_le_bytes());
    h.extend_from_slice(&format.to_le_bytes());
    h.extend_from_slice(&channels.to_le_bytes());
    h.extend_from_slice(&sample_rate.to_le_bytes());
    h.extend_from_slice(&(sample_rate * block_align as u32).to_le_bytes());
    h.extend_from_slice(&block_align.to_le_bytes());
    h.extend_from_slice(&bits.to_le_bytes());
    h.extend_from_slice(&list);
    h.extend_from_slice(b"data");
    h.extend_from_slice(&(data_bytes.min(u32::MAX as u64) as u32).to_le_bytes());
    h
}

/// Copies the 32-bit float WAV `src` (as [`WavFile`] writes it) to `dst`
/// with `tags` ahead of its `data` chunk, the audio bytes unchanged.
pub fn copy_float_wav_with_tags(src: &Path, dst: &Path, tags: &WavTags) -> std::io::Result<()> {
    let bad = |what: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, what.to_owned());
    let mut input = File::open(src)?;
    let found = wav_meta::riff::chunks(&mut input).map_err(|e| match e {
        wav_meta::riff::RiffError::Io(e) => e,
        wav_meta::riff::RiffError::NotWave => bad("not a RIFF/WAVE file"),
    })?;
    let mut format = None;
    for chunk in &found.list {
        if &chunk.id == b"fmt " && chunk.size >= 16 {
            let mut f = [0u8; 16];
            input.seek(SeekFrom::Start(chunk.offset))?;
            input.read_exact(&mut f)?;
            let word = |i: usize| u16::from_le_bytes([f[i], f[i + 1]]);
            let rate = u32::from_le_bytes([f[4], f[5], f[6], f[7]]);
            if word(0) != FORMAT_IEEE_FLOAT || word(14) != 32 {
                return Err(bad("not a 32-bit float WAV"));
            }
            format = Some((word(2), rate));
        } else if &chunk.id == b"data" {
            let (channels, rate) = format.ok_or_else(|| bad("data before fmt"))?;
            let size = u64::from(chunk.size);
            input.seek(SeekFrom::Start(chunk.offset))?;
            let mut out = std::io::BufWriter::new(File::create(dst)?);
            let header = tagged_header_bytes(FORMAT_IEEE_FLOAT, channels, rate, 32, size, tags);
            out.write_all(&header)?;
            let mut data = input.take(size);
            std::io::copy(&mut data, &mut out)?;
            if size & 1 == 1 {
                out.write_all(&[0])?;
            }
            out.flush()?;
            return out.into_inner().map_err(|e| e.into_error())?.sync_all();
        }
    }
    Err(bad("no data chunk"))
}

/// Appends `samples` (clamped to the range of `bits`) to `out` as
/// little-endian PCM.
fn push_pcm(out: &mut Vec<u8>, samples: &[i32], bits: u16) {
    let max = (1i32 << (bits - 1)) - 1;
    for &s in samples {
        let s = s.clamp(-max - 1, max);
        out.extend_from_slice(&s.to_le_bytes()[..bits as usize / 8]);
    }
}

/// Writes `samples` (interleaved integers, `channels` per frame, in the
/// range of `bits` 16 or 24) as a whole PCM WAV in one go.
pub fn write_wav_pcm(
    path: &Path,
    channels: u16,
    sample_rate: u32,
    bits: u16,
    samples: &[i32],
    tags: &WavTags,
) -> std::io::Result<()> {
    let mut data = Vec::with_capacity(samples.len() * (bits as usize / 8) + 1);
    push_pcm(&mut data, samples, bits);
    let data_bytes = data.len() as u64;
    if data_bytes & 1 == 1 {
        data.push(0);
    }
    let mut w = std::io::BufWriter::new(File::create(path)?);
    w.write_all(&pcm_header_bytes(
        channels,
        sample_rate,
        bits,
        data_bytes,
        tags,
    ))?;
    w.write_all(&data)?;
    w.flush()
}

/// A PCM or 32-bit float WAV with tags being written: samples are
/// appended as they come and [`finish`](Self::finish) fixes the header's
/// sizes. Unlike [`WavFile`] the header is not crash-safe while open.
pub struct PcmWavFile {
    file: File,
    float: bool,
    channels: u16,
    sample_rate: u32,
    bits: u16,
    title: Option<String>,
    artist: Option<String>,
    software: Option<String>,
    data_bytes: u64,
    scratch: Vec<u8>,
}

impl PcmWavFile {
    pub fn create(
        path: &Path,
        channels: u16,
        sample_rate: u32,
        bits: u16,
        tags: &WavTags,
    ) -> std::io::Result<Self> {
        let mut file = File::create(path)?;
        file.write_all(&pcm_header_bytes(channels, sample_rate, bits, 0, tags))?;
        Ok(Self::new(file, false, channels, sample_rate, bits, tags))
    }

    /// A 32-bit float file, written with [`append_f32`](Self::append_f32).
    pub fn create_float(
        path: &Path,
        channels: u16,
        sample_rate: u32,
        tags: &WavTags,
    ) -> std::io::Result<Self> {
        let mut file = File::create(path)?;
        let header = tagged_header_bytes(FORMAT_IEEE_FLOAT, channels, sample_rate, 32, 0, tags);
        file.write_all(&header)?;
        Ok(Self::new(file, true, channels, sample_rate, 32, tags))
    }

    fn new(
        file: File,
        float: bool,
        channels: u16,
        sample_rate: u32,
        bits: u16,
        tags: &WavTags,
    ) -> Self {
        let own = |t: Option<&str>| t.map(str::to_owned);
        Self {
            file,
            float,
            channels,
            sample_rate,
            bits,
            title: own(tags.title),
            artist: own(tags.artist),
            software: own(tags.software),
            data_bytes: 0,
            scratch: Vec::new(),
        }
    }

    /// Whole frames appended so far.
    pub fn frames_written(&self) -> u64 {
        self.data_bytes / (self.channels as u64 * (self.bits as u64 / 8))
    }

    /// Appends interleaved samples.
    pub fn append_samples(&mut self, samples: &[i32]) -> std::io::Result<()> {
        assert!(!self.float, "append_samples on a float file");
        self.scratch.clear();
        push_pcm(&mut self.scratch, samples, self.bits);
        self.file.write_all(&self.scratch)?;
        self.data_bytes += self.scratch.len() as u64;
        Ok(())
    }

    /// Appends interleaved float samples to a file made by
    /// [`create_float`](Self::create_float).
    pub fn append_f32(&mut self, samples: &[f32]) -> std::io::Result<()> {
        assert!(self.float, "append_f32 on an integer file");
        self.scratch.clear();
        for s in samples {
            self.scratch.extend_from_slice(&s.to_le_bytes());
        }
        self.file.write_all(&self.scratch)?;
        self.data_bytes += self.scratch.len() as u64;
        Ok(())
    }

    /// Pads odd data to an even length, rewrites the header with the final
    /// sizes (its length is unchanged: the tags are the same) and syncs.
    pub fn finish(mut self) -> std::io::Result<()> {
        if self.data_bytes & 1 == 1 {
            self.file.write_all(&[0])?;
        }
        let tags = WavTags {
            title: self.title.as_deref(),
            artist: self.artist.as_deref(),
            software: self.software.as_deref(),
        };
        let format = if self.float {
            FORMAT_IEEE_FLOAT
        } else {
            FORMAT_PCM
        };
        let header = tagged_header_bytes(
            format,
            self.channels,
            self.sample_rate,
            self.bits,
            self.data_bytes,
            &tags,
        );
        self.file.seek(SeekFrom::Start(0))?;
        self.file.write_all(&header)?;
        self.file.sync_all()
    }
}

/// What `repair_header` did to a file.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Repair {
    /// Not a file `WavFile` wrote (or shorter than its header): left untouched.
    NotOurs,
    /// The header already described the file.
    Unchanged,
    /// The header's sizes now describe `frames` whole frames.
    Repaired { frames: u64 },
}

/// Makes the header of a take a crash cut off describe all the audio that reached the disk
/// (`flush_header` runs only every few seconds). Only the layout `WavFile` writes is touched;
/// a torn last frame is cut off the file.
pub fn repair_header(path: &Path) -> std::io::Result<Repair> {
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)?;
    let len = file.metadata()?.len();
    let mut head = [0u8; WAV_HEADER_LEN as usize];
    if len < WAV_HEADER_LEN || file.read_exact(&mut head).is_err() {
        return Ok(Repair::NotOurs);
    }
    let channels = u16::from_le_bytes([head[22], head[23]]);
    let sample_rate = u32::from_le_bytes([head[24], head[25], head[26], head[27]]);
    // Bounds first: `header_bytes` multiplies these, and the file is untrusted.
    if !(1..=256).contains(&channels) || !(1..=768_000).contains(&sample_rate) {
        return Ok(Repair::NotOurs);
    }
    // Everything but the two size fields must be what the writer writes for this format.
    let template = header_bytes(channels, sample_rate, 0);
    if head[..4] != template[..4] || head[8..40] != template[8..40] {
        return Ok(Repair::NotOurs);
    }
    let block_align = channels as u64 * (BITS_PER_SAMPLE as u64 / 8);
    let frames = (len - WAV_HEADER_LEN) / block_align;
    let expected = header_bytes(channels, sample_rate, frames * block_align);
    if head == expected && len == WAV_HEADER_LEN + frames * block_align {
        return Ok(Repair::Unchanged);
    }
    file.set_len(WAV_HEADER_LEN + frames * block_align)?;
    WavFile::write_header(&mut file, channels, sample_rate, frames)?;
    file.sync_all()?;
    Ok(Repair::Repaired { frames })
}

/// A float WAV file being recorded: samples are appended as they come,
/// and the header's size fields follow on each `flush_header`.
pub struct WavFile {
    file: File,
    channels: u16,
    sample_rate: u32,
    frames_written: u64,
}

impl WavFile {
    /// Creates `path` with a header for zero frames.
    pub fn create(path: &Path, channels: u16, sample_rate: u32) -> std::io::Result<Self> {
        let mut file = File::create(path)?;
        Self::write_header(&mut file, channels, sample_rate, 0)?;
        Ok(Self {
            file,
            channels,
            sample_rate,
            frames_written: 0,
        })
    }

    pub fn channels(&self) -> u16 {
        self.channels
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Whole frames appended so far.
    pub fn frames_written(&self) -> u64 {
        self.frames_written
    }

    /// Writes the header from the start, sized for `frames`. Leaves the
    /// cursor after the header; a mid-recording caller restores it.
    fn write_header(
        file: &mut File,
        channels: u16,
        sample_rate: u32,
        frames: u64,
    ) -> std::io::Result<()> {
        let block_align = channels as u64 * (BITS_PER_SAMPLE as u64 / 8);
        file.seek(SeekFrom::Start(0))?;
        file.write_all(&header_bytes(
            channels,
            sample_rate,
            frames.saturating_mul(block_align),
        ))?;
        debug_assert_eq!(file.stream_position().unwrap(), WAV_HEADER_LEN);
        Ok(())
    }

    /// Appends interleaved samples; `scratch` is caller-owned so repeated
    /// calls don't allocate.
    pub fn append_samples(
        &mut self,
        samples: &[f32],
        scratch: &mut Vec<u8>,
    ) -> std::io::Result<()> {
        scratch.clear();
        scratch.reserve(samples.len() * 4);
        for &s in samples {
            scratch.extend_from_slice(&s.to_le_bytes());
        }
        self.file.seek(SeekFrom::End(0))?;
        self.file.write_all(scratch)?;
        self.frames_written += samples.len() as u64 / self.channels.max(1) as u64;
        Ok(())
    }

    /// Rewrites the header's size fields and restores the cursor: a crash
    /// right after leaves a valid file up to this point.
    pub fn flush_header(&mut self) -> std::io::Result<()> {
        Self::write_header(
            &mut self.file,
            self.channels,
            self.sample_rate,
            self.frames_written,
        )?;
        self.file.seek(SeekFrom::End(0))?;
        Ok(())
    }

    /// Drops every frame after the first `frames` (none if there are no
    /// more), header included.
    pub fn truncate_frames(&mut self, frames: u64) -> std::io::Result<()> {
        if frames >= self.frames_written {
            return Ok(());
        }
        let frame_bytes = self.channels as u64 * (BITS_PER_SAMPLE as u64 / 8);
        self.file.set_len(WAV_HEADER_LEN + frames * frame_bytes)?;
        self.frames_written = frames;
        self.flush_header()
    }

    /// `fsync`: everything written so far reaches the disk. Slow on a slow
    /// disk, so a caller that must stay responsive runs it on its own
    /// thread.
    pub fn sync(&self) -> std::io::Result<()> {
        self.file.sync_all()
    }

    /// The final header, then `fsync`. Errors are ignored: there is no
    /// one left to report them to.
    pub fn finalize(mut self) {
        let _ = self.flush_header();
        let _ = self.sync();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use test_tmp::TestDir;

    #[test]
    fn truncating_keeps_the_first_frames_and_fixes_the_header() {
        let dir = TestDir::new("wav_writer");
        let path = dir.join("truncate.wav");
        let mut file = WavFile::create(&path, 2, 48_000).unwrap();
        let samples: Vec<f32> = (0..20).map(|i| i as f32).collect();
        file.append_samples(&samples, &mut Vec::new()).unwrap();
        file.truncate_frames(4).unwrap();
        file.truncate_frames(9).unwrap(); // more than there are: nothing
        assert_eq!(file.frames_written(), 4);
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(bytes.len() as u64, WAV_HEADER_LEN + 4 * 2 * 4);
        assert_eq!(&bytes[..44], &header_bytes(2, 48_000, 4 * 2 * 4));
    }

    /// The bytes the app's hand-rolled writer produced.
    #[test]
    fn the_header_matches_the_canonical_float_wav_layout() {
        let h = header_bytes(2, 48_000, 800);
        let mut expected = Vec::new();
        expected.extend_from_slice(b"RIFF");
        expected.extend_from_slice(&836u32.to_le_bytes());
        expected.extend_from_slice(b"WAVEfmt ");
        expected.extend_from_slice(&16u32.to_le_bytes());
        expected.extend_from_slice(&3u16.to_le_bytes());
        expected.extend_from_slice(&2u16.to_le_bytes());
        expected.extend_from_slice(&48_000u32.to_le_bytes());
        expected.extend_from_slice(&384_000u32.to_le_bytes());
        expected.extend_from_slice(&8u16.to_le_bytes());
        expected.extend_from_slice(&32u16.to_le_bytes());
        expected.extend_from_slice(b"data");
        expected.extend_from_slice(&800u32.to_le_bytes());
        assert_eq!(&h[..], &expected[..]);
    }

    #[test]
    fn sizes_clamp_past_four_gigabytes() {
        let h = header_bytes(2, 48_000, 5_000_000_000);
        assert_eq!(&h[4..8], &u32::MAX.to_le_bytes());
        assert_eq!(&h[40..44], &u32::MAX.to_le_bytes());
    }

    /// Streaming and one-shot writes of the same samples are the same file.
    #[test]
    fn a_finalized_wav_file_equals_the_one_shot_write() {
        let dir = TestDir::new("wav_writer");
        let samples: Vec<f32> = (0..1000).map(|i| (i as f32 * 0.01).sin()).collect();
        let streamed = dir.join("streamed.wav");
        let mut file = WavFile::create(&streamed, 2, 44_100).unwrap();
        let mut scratch = Vec::new();
        for chunk in samples.chunks(130) {
            file.append_samples(chunk, &mut scratch).unwrap();
        }
        assert_eq!(file.frames_written(), 500);
        file.finalize();
        let one_shot = dir.join("one_shot.wav");
        write_wav_f32(&one_shot, 2, 44_100, &samples).unwrap();
        assert_eq!(
            std::fs::read(&streamed).unwrap(),
            std::fs::read(&one_shot).unwrap()
        );
    }

    /// Before the final header, the file is valid up to the last flush.
    #[test]
    fn flush_header_covers_everything_appended_so_far() {
        let dir = TestDir::new("wav_writer");
        let path = dir.join("flushed.wav");
        let mut file = WavFile::create(&path, 1, 8_000).unwrap();
        let mut scratch = Vec::new();
        file.append_samples(&[0.5; 10], &mut scratch).unwrap();
        file.flush_header().unwrap();
        file.append_samples(&[0.25; 4], &mut scratch).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[40..44], &40u32.to_le_bytes(), "10 frames flushed");
        assert_eq!(bytes.len(), 44 + 14 * 4, "the later samples are on disk");
        drop(file);
    }

    /// A minimal RIFF walk: (chunk id, payload) in file order.
    fn chunks(bytes: &[u8]) -> Vec<([u8; 4], Vec<u8>)> {
        assert_eq!(&bytes[..4], b"RIFF");
        assert_eq!(
            u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize,
            bytes.len() - 8
        );
        assert_eq!(&bytes[8..12], b"WAVE");
        let mut at = 12;
        let mut out = Vec::new();
        while at < bytes.len() {
            let id: [u8; 4] = bytes[at..at + 4].try_into().unwrap();
            let size = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
            out.push((id, bytes[at + 8..at + 8 + size].to_vec()));
            at += 8 + size + (size & 1);
        }
        assert_eq!(at, bytes.len(), "chunks tile the file");
        out
    }

    /// The INFO strings of a `LIST` payload, NUL stripped.
    fn info(payload: &[u8]) -> Vec<([u8; 4], String)> {
        assert_eq!(&payload[..4], b"INFO");
        let mut at = 4;
        let mut out = Vec::new();
        while at < payload.len() {
            let id: [u8; 4] = payload[at..at + 4].try_into().unwrap();
            let size = u32::from_le_bytes(payload[at + 4..at + 8].try_into().unwrap()) as usize;
            let text = &payload[at + 8..at + 8 + size];
            assert_eq!(text.last(), Some(&0), "NUL-terminated");
            out.push((id, String::from_utf8(text[..size - 1].to_vec()).unwrap()));
            at += 8 + size + (size & 1);
        }
        out
    }

    const TAGS: WavTags = WavTags {
        title: Some("Sunrise"),
        artist: Some("Bram"),
        software: Some("Slimphonic 0.7"),
    };

    #[test]
    fn pcm_headers_describe_16_and_24_bit_data() {
        for (bits, align, rate_bytes) in [(16u16, 4u16, 176_400u32), (24, 6, 264_600)] {
            let h = pcm_header_bytes(2, 44_100, bits, 1200, &WavTags::default());
            assert_eq!(h.len(), 44);
            assert_eq!(u16::from_le_bytes([h[20], h[21]]), 1, "PCM");
            assert_eq!(
                u32::from_le_bytes(h[28..32].try_into().unwrap()),
                rate_bytes
            );
            assert_eq!(u16::from_le_bytes([h[32], h[33]]), align);
            assert_eq!(u16::from_le_bytes([h[34], h[35]]), bits);
            assert_eq!(u32::from_le_bytes(h[40..44].try_into().unwrap()), 1200);
            assert_eq!(u32::from_le_bytes(h[4..8].try_into().unwrap()), 36 + 1200);
        }
    }

    #[test]
    fn the_info_chunk_carries_the_tags_and_pads_odd_strings() {
        let dir = TestDir::new("wav_writer");
        let path = dir.join("tags.wav");
        write_wav_pcm(&path, 1, 48_000, 16, &[1, -2, 3], &TAGS).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let all = chunks(&bytes);
        let ids: Vec<_> = all.iter().map(|(id, _)| *id).collect();
        assert_eq!(ids, [*b"fmt ", *b"LIST", *b"data"]);
        let got = info(&all[1].1);
        assert_eq!(
            got,
            [
                (*b"INAM", "Sunrise".to_string()),
                (*b"IART", "Bram".to_string()),
                (*b"ISFT", "Slimphonic 0.7".to_string()),
            ]
        );
        // "Sunrise" + NUL is 8 bytes (even), "Bram" + NUL is 5: padded.
        assert_eq!(all[1].1.len() % 2, 0);
        assert!(all[1].1.len() > 4 + 3 * 8 + 8 + 5 + 15);
    }

    #[test]
    fn untagged_files_have_no_list_chunk_and_odd_data_is_padded() {
        let dir = TestDir::new("wav_writer");
        let path = dir.join("odd.wav");
        // Three 24-bit mono samples: 9 data bytes.
        write_wav_pcm(&path, 1, 44_100, 24, &[1, 2, 3], &WavTags::default()).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let all = chunks(&bytes);
        assert_eq!(all.len(), 2);
        assert_eq!(all[1].1.len(), 9);
        assert_eq!(bytes.len() % 2, 0);
    }

    #[test]
    fn a_tagged_float_copy_keeps_the_audio_bit_exact_and_puts_list_before_data() {
        let dir = TestDir::new("wav_writer");
        let samples: Vec<f32> = (0..3001).map(|n| (n as f32 * 0.37).sin() * 0.9).collect();
        let src = dir.join("copy_src.wav");
        let dst = dir.join("copy_dst.wav");
        write_wav_f32(&src, 1, 44_100, &samples).unwrap();
        copy_float_wav_with_tags(&src, &dst, &TAGS).unwrap();
        let bytes = std::fs::read(&dst).unwrap();
        let parts = chunks(&bytes);
        let ids: Vec<_> = parts.iter().map(|(id, _)| *id).collect();
        assert_eq!(ids, [*b"fmt ", *b"LIST", *b"data"]);
        assert_eq!(info(&parts[1].1).len(), 3);
        let (a, b) = (
            audio_decode::decode_audio_file(&src).unwrap(),
            audio_decode::decode_audio_file(&dst).unwrap(),
        );
        assert_eq!(a.samples, b.samples);
        assert_eq!(b.sample_rate, 44_100);
        // No tags: the plain file back, byte for byte.
        copy_float_wav_with_tags(&src, &dst, &WavTags::default()).unwrap();
        assert_eq!(std::fs::read(&src).unwrap(), std::fs::read(&dst).unwrap());
    }

    #[test]
    fn a_streamed_tagged_float_file_decodes_bit_exact_with_its_tags_first() {
        let dir = TestDir::new("wav_writer");
        let samples: Vec<f32> = (0..2000).map(|n| (n as f32 * 0.11).cos() * 0.8).collect();
        let path = dir.join("float_streamed.wav");
        let mut file = PcmWavFile::create_float(&path, 2, 48_000, &TAGS).unwrap();
        for chunk in samples.chunks(77) {
            file.append_f32(chunk).unwrap();
        }
        assert_eq!(file.frames_written(), 1000);
        file.finish().unwrap();
        let parts = chunks(&std::fs::read(&path).unwrap());
        assert_eq!(&parts[1].0, b"LIST");
        assert_eq!(&parts[2].0, b"data");
        let back = audio_decode::decode_audio_file(&path).unwrap();
        assert_eq!(back.samples, samples);
        assert_eq!(back.sample_rate, 48_000);
    }

    /// Writes the range's edges and a ramp, reads them back through
    /// symphonia: the same integers, bit for bit.
    #[test]
    fn pcm_wavs_decode_bit_exact_through_symphonia() {
        let dir = TestDir::new("wav_writer");
        for bits in [16u16, 24] {
            let max = (1i32 << (bits - 1)) - 1;
            let mut samples = vec![0, 1, -1, max, -max - 1, max - 1, -max];
            samples.extend((0..2000).map(|n| (n * 7919 % (2 * max)) - max));
            if samples.len() % 2 == 1 {
                samples.push(5);
            }
            let one_shot = dir.join(format!("rt_oneshot_{bits}.wav"));
            write_wav_pcm(&one_shot, 2, 44_100, bits, &samples, &TAGS).unwrap();
            let streamed = dir.join(format!("rt_streamed_{bits}.wav"));
            let mut file = PcmWavFile::create(&streamed, 2, 44_100, bits, &TAGS).unwrap();
            for chunk in samples.chunks(100) {
                file.append_samples(chunk).unwrap();
            }
            assert_eq!(file.frames_written(), samples.len() as u64 / 2);
            file.finish().unwrap();
            assert_eq!(
                std::fs::read(&one_shot).unwrap(),
                std::fs::read(&streamed).unwrap()
            );
            let decoded = audio_decode::decode_audio_file(&streamed).unwrap();
            assert_eq!(decoded.sample_rate, 44_100);
            let scale = (1u64 << (bits - 1)) as f32;
            let back: Vec<i32> = decoded.samples.iter().map(|s| (s * scale) as i32).collect();
            assert_eq!(back, samples, "{bits}-bit");
        }
    }

    #[test]
    fn out_of_range_samples_clamp() {
        let dir = TestDir::new("wav_writer");
        let path = dir.join("clamp.wav");
        write_wav_pcm(&path, 1, 8_000, 16, &[40_000, -40_000], &WavTags::default()).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[44..48], &[0xff, 0x7f, 0x00, 0x80]);
    }

    /// Writes `frames` mono or stereo frames, then returns the path (header already final).
    fn take_file(dir: &TestDir, name: &str, channels: u16, frames: usize) -> std::path::PathBuf {
        let path = dir.join(name);
        let mut file = WavFile::create(&path, channels, 48_000).unwrap();
        let samples: Vec<f32> = (0..frames * channels as usize)
            .map(|i| i as f32 * 0.001)
            .collect();
        file.append_samples(&samples, &mut Vec::new()).unwrap();
        file.finalize();
        path
    }

    fn set_header_frames(path: &Path, channels: u16, frames: u64) {
        let mut file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        WavFile::write_header(&mut file, channels, 48_000, frames).unwrap();
    }

    #[test]
    fn a_header_that_claims_less_than_the_file_holds_is_repaired() {
        for channels in [1u16, 2, 6] {
            let dir = TestDir::new("wav_writer");
            let path = take_file(&dir, "cut.wav", channels, 3000);
            let whole = std::fs::read(&path).unwrap();
            set_header_frames(&path, channels, 1000);
            assert_eq!(
                repair_header(&path).unwrap(),
                Repair::Repaired { frames: 3000 }
            );
            assert_eq!(std::fs::read(&path).unwrap(), whole);
        }
    }

    #[test]
    fn a_zero_frame_header_with_data_is_repaired() {
        let dir = TestDir::new("wav_writer");
        let path = take_file(&dir, "zero.wav", 2, 500);
        let whole = std::fs::read(&path).unwrap();
        set_header_frames(&path, 2, 0);
        assert_eq!(
            repair_header(&path).unwrap(),
            Repair::Repaired { frames: 500 }
        );
        assert_eq!(std::fs::read(&path).unwrap(), whole);
    }

    #[test]
    fn a_torn_last_frame_is_left_out() {
        let dir = TestDir::new("wav_writer");
        let path = take_file(&dir, "torn.wav", 2, 100);
        let mut bytes = std::fs::read(&path).unwrap();
        bytes.extend_from_slice(&[1, 2, 3, 4, 5]);
        std::fs::write(&path, &bytes).unwrap();
        assert_eq!(
            repair_header(&path).unwrap(),
            Repair::Repaired { frames: 100 }
        );
        let fixed = std::fs::read(&path).unwrap();
        assert_eq!(fixed.len() as u64, WAV_HEADER_LEN + 100 * 8);
        assert_eq!(&fixed[..44], &header_bytes(2, 48_000, 800));
    }

    #[test]
    fn a_correct_header_is_left_untouched() {
        let dir = TestDir::new("wav_writer");
        let path = take_file(&dir, "fine.wav", 2, 100);
        let before = std::fs::read(&path).unwrap();
        assert_eq!(repair_header(&path).unwrap(), Repair::Unchanged);
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[test]
    fn a_file_that_is_not_ours_is_left_untouched() {
        let dir = TestDir::new("wav_writer");
        let tagged = dir.join("tagged.wav");
        write_wav_pcm(&tagged, 2, 48_000, 16, &[1, 2, 3, 4], &TAGS).unwrap();
        let text = dir.join("text.wav");
        std::fs::write(&text, vec![b'x'; 200]).unwrap();
        let short = dir.join("short.wav");
        std::fs::write(&short, b"RIFF").unwrap();
        for path in [tagged, text, short] {
            let before = std::fs::read(&path).unwrap();
            assert_eq!(repair_header(&path).unwrap(), Repair::NotOurs);
            assert_eq!(std::fs::read(&path).unwrap(), before);
        }
    }
}
