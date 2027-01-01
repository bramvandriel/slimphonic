//! A Sampler's slices as WAV files in the project's samples folder, one per slice, for Send
//! to Drum Kit (plan 4.7, B17). The app decodes the sample itself, applies the Sampler's
//! edits and cuts each slice as the Sampler plays it: unstretched, reversed when the slice
//! is, with the slice fades baked in. Gain and pitch stay out of the file; the kit's `.sfz`
//! carries them. Blocking: run it on a `one_shot::OneShot` worker.

use std::io;
use std::path::{Path, PathBuf};

use sample_asset::{FadeDirection, SampleAsset, SampleEdits};

use crate::platform::fs::{write_atomic_with, Durability};

/// One slice as the Sampler plays it: fractions of the edit-applied, unstretched sample
/// (the played start, after the zero-crossing snap, and the played end).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SliceSpan {
    pub start: f32,
    pub end: f32,
    pub reverse: bool,
    /// Its number in the Sampler from 1, which names the file.
    pub number: usize,
}

/// Everything one export needs, owned, so it can move to a worker thread.
#[derive(Clone, Debug)]
pub(crate) struct SliceExport {
    /// The Sampler's sample file.
    pub source: PathBuf,
    /// The Sampler's edits; `reverse` is ignored (Slicer mode plays the sample forward).
    pub edits: SampleEdits,
    pub slices: Vec<SliceSpan>,
    /// The project's samples folder (`project::samples_dir`).
    pub samples: PathBuf,
}

/// One written slice file: the slice's index in `SliceExport::slices` and its path.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SliceFile {
    pub index: usize,
    pub path: PathBuf,
}

/// What an export wrote, in slice order, and how many slices were too short to have a frame.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct SliceFiles {
    pub files: Vec<SliceFile>,
    pub skipped: usize,
}

/// `<sample stem> slice NN`: the slice's number from 1, two digits, three once an export
/// numbers a hundred or more, so the files sort in slice order. The kit's `.sfz` writes the
/// name unescaped, so `=`, `#` and whitespace but a plain space do not get into it.
pub(crate) fn slice_file_stem(sample_stem: &str, number: usize, highest: usize) -> String {
    let width = if highest >= 100 { 3 } else { 2 };
    let odd = |c: char| c == '=' || c == '#' || (c.is_whitespace() && c != ' ');
    let stem = sample_stem.replace(odd, "_");
    format!("{stem} slice {number:0width$}")
}

/// A hidden file in `samples` for one slice to be written to before it is named by its content;
/// no two calls, in this process or another, give the same one.
fn temporary_slice_file(samples: &Path, extension: &str) -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    samples.join(format!(".slice-{}-{n}.{extension}", std::process::id()))
}

/// Writes the kit of the slice files, `text`, into `samples` under its content name, so an
/// earlier send's kit is never overwritten.
pub(crate) fn store_slice_kit(samples: &Path, stem: &str, text: &str) -> io::Result<PathBuf> {
    let part = temporary_slice_file(samples, "sfz");
    let stored = write_atomic_with(&part, Durability::Synced, |tmp| std::fs::write(tmp, text))
        .and_then(|()| {
            crate::project::store_sample(
                samples,
                &format!("{stem} slices"),
                &part,
                crate::project::Place::Move,
                Durability::Synced,
            )
        });
    if stored.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    stored.map(|done| done.path)
}

/// Decodes `export.source`, writes one WAV per slice of at least one frame and returns them,
/// or an error that names the file. On an error no file of this export is left behind.
pub(crate) fn export_slices(export: &SliceExport) -> Result<SliceFiles, String> {
    export_slices_with(export, wav_writer::write_wav_f32)
}

/// `export_slices` with the WAV writer passed in, so a test can make a write fail.
fn export_slices_with(
    export: &SliceExport,
    write: impl Fn(&Path, u16, u32, &[f32]) -> io::Result<()>,
) -> Result<SliceFiles, String> {
    let source = &export.source;
    let decoded = audio_decode::decode_mono_or_stereo(source)
        .map_err(|e| format!("could not read {}: {e}", source.display()))?;
    if decoded.sample_rate == 0 {
        return Err(format!("{} has no sample rate", source.display()));
    }
    let mut asset = SampleAsset::new(decoded.channels, decoded.sample_rate, decoded.samples);
    asset.set_edits(SampleEdits {
        reverse: false,
        ..export.edits
    });

    std::fs::create_dir_all(&export.samples)
        .map_err(|e| format!("could not create {}: {e}", export.samples.display()))?;
    let sample_stem = source
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "sample".to_string());

    let highest = export.slices.iter().map(|s| s.number).max().unwrap_or(0);
    let mut out = SliceFiles::default();
    let mut fresh = Vec::new();
    for (index, span) in export.slices.iter().enumerate() {
        let frames = render_slice(&asset, span);
        if frames.is_empty() {
            out.skipped += 1;
            continue;
        }
        let stem = slice_file_stem(&sample_stem, span.number, highest);
        // Written beside its place first: its name comes from what it holds.
        let part = temporary_slice_file(&export.samples, "wav");
        let stored = write_atomic_with(&part, Durability::Synced, |tmp| {
            write(tmp, asset.channels, asset.sample_rate, &frames)
        })
        .and_then(|()| {
            crate::project::store_sample(
                &export.samples,
                &stem,
                &part,
                crate::project::Place::Move,
                Durability::Synced,
            )
        });
        match stored {
            Ok(done) => {
                // A reused file belongs to someone else: it stays if this export is undone.
                fresh.extend((done.written > 0).then(|| done.path.clone()));
                out.files.push(SliceFile {
                    index,
                    path: done.path,
                });
            }
            Err(e) => {
                // All of the export or none of it: the files already written go too.
                let _ = std::fs::remove_file(&part);
                for file in &fresh {
                    let _ = std::fs::remove_file(file);
                }
                return Err(format!("could not write {}: {e}", stem));
            }
        }
    }
    Ok(out)
}

/// The interleaved frames of `span` in `asset` with its edits applied, reversed when the slice
/// is, the slice fades (`SLICE_FADE_IN_SECS`, `SLICE_FADE_OUT_SECS`, the plugin's) over its
/// first and last frames. Empty when the span holds no frame.
pub(crate) fn render_slice(asset: &SampleAsset, span: &SliceSpan) -> Vec<f32> {
    let total = asset.frame_count();
    // Floored, as the plugin turns a fraction into a frame.
    let frame_of = |at: f32| ((f64::from(at.clamp(0.0, 1.0)) * total as f64) as usize).min(total);
    let (first, end) = (frame_of(span.start), frame_of(span.end));
    if end <= first {
        return Vec::new();
    }
    let channels = asset.channels.max(1);
    let mut data: Vec<f32> = (first..end)
        .flat_map(|frame| (0..channels).map(move |ch| (ch, frame)))
        .map(|(ch, frame)| asset.read_edited(usize::from(ch), frame as i64))
        .collect();
    let len = end - first;
    if span.reverse {
        sample_asset::reverse_range(&mut data, channels, 0, len);
    }
    let rate = asset.sample_rate as f32;
    let fade = |secs: f32| (secs * rate).round() as usize;
    // A slice shorter than both fades gets the fade in over its first half at most.
    let fade_in = fade(sample_asset::SLICE_FADE_IN_SECS).min(len / 2);
    let fade_out = fade(sample_asset::SLICE_FADE_OUT_SECS).min(len - fade_in);
    sample_asset::apply_fade_range(&mut data, channels, 0, fade_in, FadeDirection::In);
    sample_asset::apply_fade_range(&mut data, channels, len - fade_out, len, FadeDirection::Out);
    data
}

#[cfg(test)]
mod tests;
