//! Writes 32-bit float WAV files: the 44-byte header, a one-shot writer
//! (`write_wav_f32`), and `WavFile`, the crash-safe streaming writer the
//! app's take writer and the Recorder plugin both record through. Its
//! header is rewritten on each `flush_header`, so an unclean shutdown
//! mid-recording still leaves a playable file up to the last flush.

use std::fs::File;
use std::io::{Seek, SeekFrom, Write};
use std::path::Path;

/// Every header this crate writes is this long; sample data follows it.
pub const WAV_HEADER_LEN: u64 = 44;
const BITS_PER_SAMPLE: u16 = 32;
const FORMAT_IEEE_FLOAT: u16 = 3;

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

    #[test]
    fn truncating_keeps_the_first_frames_and_fixes_the_header() {
        let path =
            std::env::temp_dir().join(format!("wav_writer_truncate_{}.wav", std::process::id()));
        let mut file = WavFile::create(&path, 2, 48_000).unwrap();
        let samples: Vec<f32> = (0..20).map(|i| i as f32).collect();
        file.append_samples(&samples, &mut Vec::new()).unwrap();
        file.truncate_frames(4).unwrap();
        file.truncate_frames(9).unwrap(); // more than there are: nothing
        assert_eq!(file.frames_written(), 4);
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(bytes.len() as u64, WAV_HEADER_LEN + 4 * 2 * 4);
        assert_eq!(&bytes[..44], &header_bytes(2, 48_000, 4 * 2 * 4));
        let _ = std::fs::remove_file(&path);
    }

    fn temp(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("wav_writer_{name}_{}.wav", std::process::id()))
    }

    /// The bytes the app's and the Recorder's hand-rolled writers produced.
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
        let samples: Vec<f32> = (0..1000).map(|i| (i as f32 * 0.01).sin()).collect();
        let streamed = temp("streamed");
        let mut file = WavFile::create(&streamed, 2, 44_100).unwrap();
        let mut scratch = Vec::new();
        for chunk in samples.chunks(130) {
            file.append_samples(chunk, &mut scratch).unwrap();
        }
        assert_eq!(file.frames_written(), 500);
        file.finalize();
        let one_shot = temp("one_shot");
        write_wav_f32(&one_shot, 2, 44_100, &samples).unwrap();
        assert_eq!(
            std::fs::read(&streamed).unwrap(),
            std::fs::read(&one_shot).unwrap()
        );
        std::fs::remove_file(streamed).ok();
        std::fs::remove_file(one_shot).ok();
    }

    /// Before the final header, the file is valid up to the last flush.
    #[test]
    fn flush_header_covers_everything_appended_so_far() {
        let path = temp("flushed");
        let mut file = WavFile::create(&path, 1, 8_000).unwrap();
        let mut scratch = Vec::new();
        file.append_samples(&[0.5; 10], &mut scratch).unwrap();
        file.flush_header().unwrap();
        file.append_samples(&[0.25; 4], &mut scratch).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[40..44], &40u32.to_le_bytes(), "10 frames flushed");
        assert_eq!(bytes.len(), 44 + 14 * 4, "the later samples are on disk");
        drop(file);
        std::fs::remove_file(path).ok();
    }
}
