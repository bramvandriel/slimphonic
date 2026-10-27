//! Rendering one or more tracks' dry or wet signal to files aligned to song
//! time (`plans/20261027.SmoothPlayback.md` S2a), the base of Freeze and
//! Bake audio. A track render is an ordinary offline [`RenderJob`] with no
//! master and `Dry` / `Wet` stems (`render.rs`); the sink already trims each
//! tap by its own lateness, so frame 0 of a file is song sample 0 of the
//! range. [`crop_track_render`] then cuts a finished file down to its audible
//! stretch on beat lines.
// Nothing in the session calls this yet (the freeze units do).
#![allow(dead_code)]

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use super::*;

/// What a cropped track render is: the file, where it starts in the song and
/// what the song's tempo and meter were when it was made (a later tempo or
/// meter change makes it stale).
#[derive(Clone, Debug, PartialEq)]
pub struct TrackRenderOutput {
    pub path: PathBuf,
    /// The song beat of the file's first frame, on a beat of the meter.
    pub start_beat: f64,
    pub frames: u64,
    pub sample_rate: u32,
    pub tempo: f64,
    pub meter_denominator: u32,
}

/// Frames read per step while scanning and copying.
const CROP_CHUNK_FRAMES: usize = 8192;

#[cfg(test)]
thread_local! {
    /// Tests: the crop's writer fails once this many frames are written.
    pub(super) static FAIL_AFTER_FRAMES: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

impl AudioEngine {
    /// Starts rendering the `Dry` or `Wet` tap of each `(track_id, point)`
    /// from song start to `end_beats` and its ring-out, one temporary file
    /// per entry (`RenderedAudio::stems`, in this order), into `temp_dir`.
    /// `paced_by` is as in [`RenderJob`]. Finish with `poll_render`, then
    /// [`crop_track_render`] on each stem. Refused as `begin_render` is.
    pub fn begin_track_render(
        &mut self,
        tracks: Vec<(u64, TapPoint)>,
        end_beats: f64,
        temp_dir: PathBuf,
        paced_by: Option<String>,
    ) -> Result<Arc<RenderProgress>, String> {
        if tracks.is_empty() {
            return Err("Nothing to render: no tracks.".to_string());
        }
        if tracks.iter().any(|(_, tap)| *tap == TapPoint::PostFader) {
            return Err("A track render taps dry or wet.".to_string());
        }
        let stems = tracks
            .iter()
            .enumerate()
            .map(|(i, &(track_id, tap))| StemTrack {
                track_id,
                tap,
                number: i + 1,
                name: format!("track {track_id}"),
            })
            .collect();
        self.begin_render(RenderJob {
            start_beats: 0.0,
            end_beats,
            tail: TailMode::RingOut,
            temp_dir,
            master: false,
            stems,
            stems_through_master: false,
            paced_by,
        })
    }
}

fn io_err(what: &str, path: &Path, e: std::io::Error) -> String {
    format!("{what} {}: {e}", path.display())
}

/// A rendered stem: our own 44-byte-header stereo float WAV.
struct StemFile {
    reader: std::io::BufReader<std::fs::File>,
    sample_rate: u32,
    frames: u64,
    /// Interleaved read buffer.
    samples: Vec<f32>,
    bytes: Vec<u8>,
}

impl StemFile {
    fn open(path: &Path) -> Result<Self, String> {
        let file = std::fs::File::open(path).map_err(|e| io_err("Could not open", path, e))?;
        let len = file
            .metadata()
            .map_err(|e| io_err("Could not read", path, e))?
            .len();
        let mut reader = std::io::BufReader::new(file);
        let mut header = [0u8; wav_writer::WAV_HEADER_LEN as usize];
        reader
            .read_exact(&mut header)
            .map_err(|e| io_err("Could not read", path, e))?;
        let format = u16::from_le_bytes([header[20], header[21]]);
        let channels = u16::from_le_bytes([header[22], header[23]]);
        let sample_rate = u32::from_le_bytes([header[24], header[25], header[26], header[27]]);
        if format != 3 || channels != 2 {
            return Err(format!("{} is not a stereo float render.", path.display()));
        }
        Ok(Self {
            reader,
            sample_rate,
            frames: (len - wav_writer::WAV_HEADER_LEN) / 8,
            samples: Vec::new(),
            bytes: Vec::new(),
        })
    }

    /// The next up to `max_frames` frames, interleaved; empty at the end.
    fn next(&mut self, max_frames: usize) -> std::io::Result<&[f32]> {
        self.bytes.resize(max_frames * 8, 0);
        let mut filled = 0;
        while filled < self.bytes.len() {
            match self.reader.read(&mut self.bytes[filled..])? {
                0 => break,
                n => filled += n,
            }
        }
        self.samples.clear();
        self.samples.extend(
            self.bytes[..filled / 4 * 4]
                .as_chunks::<4>()
                .0
                .iter()
                .map(|b| f32::from_le_bytes(*b)),
        );
        Ok(&self.samples)
    }
}

/// The first frame and one past the last frame with a sample above the
/// quiet threshold.
fn audible_span(stem: &mut StemFile) -> std::io::Result<Option<(u64, u64)>> {
    let threshold = 10f32.powf(TAIL_QUIET_DBFS / 20.0);
    let mut span: Option<(u64, u64)> = None;
    let mut at = 0u64;
    loop {
        let chunk = stem.next(CROP_CHUNK_FRAMES)?;
        if chunk.is_empty() {
            return Ok(span);
        }
        for (i, frame) in chunk.as_chunks::<2>().0.iter().enumerate() {
            if frame.iter().any(|s| s.abs() > threshold) {
                let frame_no = at + i as u64;
                span = Some((span.map_or(frame_no, |s| s.0), frame_no + 1));
            }
        }
        at += (chunk.len() / 2) as u64;
    }
}

/// Crops the finished stem file `stem` (stereo float, frame 0 at song beat
/// `range_start_beat`) to its audible stretch: the first and the last frame
/// above -96 dBFS ([`TAIL_QUIET_DBFS`]), the start rounded down and the end
/// up to a beat of the meter (a quarter note in /4, an eighth in /8; `f64`
/// beats from the song start). Silence shorter than a beat therefore stays
/// at the edges. The stretch is written to `<dest>.tmp`, renamed to `dest`,
/// read back and its frame count checked. `Ok(None)`: nothing rose above the
/// threshold, no file was written. An error leaves neither `dest` nor the
/// temporary file behind. `stem` itself stays for the caller to remove.
pub fn crop_track_render(
    stem: &Path,
    dest: &Path,
    tempo: f64,
    meter_denominator: u32,
    range_start_beat: f64,
) -> Result<Option<TrackRenderOutput>, String> {
    let mut tmp_name = dest.as_os_str().to_owned();
    tmp_name.push(".tmp");
    let tmp = PathBuf::from(tmp_name);
    let result = crop_to(stem, &tmp, dest, tempo, meter_denominator, range_start_beat);
    if !matches!(result, Ok(Some(_))) {
        let _ = std::fs::remove_file(&tmp);
        if result.is_err() {
            let _ = std::fs::remove_file(dest);
        }
    }
    result
}

fn crop_to(
    stem: &Path,
    tmp: &Path,
    dest: &Path,
    tempo: f64,
    meter_denominator: u32,
    range_start_beat: f64,
) -> Result<Option<TrackRenderOutput>, String> {
    let mut source = StemFile::open(stem)?;
    let Some((first, end)) =
        audible_span(&mut source).map_err(|e| io_err("Could not read", stem, e))?
    else {
        return Ok(None);
    };
    let rate = source.sample_rate;
    let frames_per_beat = 60.0 * rate as f64 / tempo.max(1.0);
    // A beat of the meter in quarter-note beats.
    let unit = 4.0 / meter_denominator.max(1) as f64;
    // A frame covers [n, n + 1): judge its middle, so a frame sitting on a
    // beat line rounds to that line, not the one before.
    let start_beat = (((range_start_beat + (first as f64 + 0.5) / frames_per_beat) / unit).floor()
        * unit)
        .max(range_start_beat);
    let end_beat = ((range_start_beat + (end as f64 - 0.5) / frames_per_beat) / unit).ceil() * unit;
    let start_frame =
        (((start_beat - range_start_beat) * frames_per_beat).round() as u64).min(first);
    let end_frame = (((end_beat - range_start_beat) * frames_per_beat).round() as u64).max(end);
    let frames = end_frame - start_frame;

    let mut out = wav_writer::WavFile::create(tmp, 2, rate)
        .map_err(|e| io_err("Could not create", tmp, e))?;
    skip_frames(&mut source, start_frame).map_err(|e| io_err("Could not read", stem, e))?;
    let mut bytes = Vec::new();
    let mut zeros: Vec<f32> = Vec::new();
    while out.frames_written() < frames {
        let want = ((frames - out.frames_written()) as usize).min(CROP_CHUNK_FRAMES);
        let chunk = source
            .next(want)
            .map_err(|e| io_err("Could not read", stem, e))?;
        let written = if chunk.is_empty() {
            // Past the file's end: the rounded-up end is silence.
            zeros.clear();
            zeros.resize(want * 2, 0.0);
            out.append_samples(&zeros, &mut bytes)
        } else {
            out.append_samples(chunk, &mut bytes)
        };
        written.map_err(|e| io_err("Could not write", tmp, e))?;
        #[cfg(test)]
        if FAIL_AFTER_FRAMES
            .with(|f| f.get())
            .is_some_and(|n| out.frames_written() >= n)
        {
            return Err(io_err(
                "Could not write",
                tmp,
                std::io::Error::other("injected failure"),
            ));
        }
    }
    out.flush_header()
        .and_then(|()| out.sync())
        .map_err(|e| io_err("Could not write", tmp, e))?;
    drop(out);
    std::fs::rename(tmp, dest).map_err(|e| io_err("Could not move into place", dest, e))?;
    let back = audio_decode::decode_audio_file(dest)
        .map_err(|e| format!("Could not read back {}: {e}", dest.display()))?;
    let back_frames = (back.samples.len() / 2) as u64;
    if back_frames != frames || back.sample_rate != rate {
        return Err(format!(
            "{} came back with {back_frames} frames, expected {frames}.",
            dest.display()
        ));
    }
    Ok(Some(TrackRenderOutput {
        path: dest.to_path_buf(),
        start_beat,
        frames,
        sample_rate: rate,
        tempo,
        meter_denominator,
    }))
}

fn skip_frames(source: &mut StemFile, frames: u64) -> std::io::Result<()> {
    source
        .reader
        .seek(SeekFrom::Start(wav_writer::WAV_HEADER_LEN + frames * 8))
        .map(|_| ())
}
