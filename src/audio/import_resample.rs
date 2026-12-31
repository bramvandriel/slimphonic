//! Import-time sample-rate conversion and the resampling audio file loaders.

use super::*;

/// 64 taps total. Offline, so cost is irrelevant; the width buys a sharp
/// cutoff (well under -80dB stopband) so downsampling doesn't alias.
pub(super) const IMPORT_SINC_HALF_WIDTH: usize = 32;

/// Band-limited sample-rate conversion of an interleaved stereo buffer,
/// via `resampling::sinc_interpolate` — the same windowed-sinc kernel
/// the Sampler plays back with. When downsampling, the kernel's cutoff
/// is scaled to the *target* Nyquist so content above it is removed
/// rather than folded back (plain linear interpolation, which this
/// replaced, did no filtering at all).
#[cfg(test)]
pub(crate) fn resample_stereo_sinc(
    stereo_src: &[f32],
    src_rate: u32,
    target_rate: u32,
) -> Vec<f32> {
    let frame_count_src = stereo_src.len() / 2;
    let ratio = target_rate as f64 / src_rate as f64;
    let out_frames = ((frame_count_src as f64) * ratio).round() as usize;
    let left: Vec<f32> = stereo_src.iter().step_by(2).copied().collect();
    let right: Vec<f32> = stereo_src.iter().skip(1).step_by(2).copied().collect();
    let cutoff_scale = (ratio as f32).min(1.0);
    let mut out = Vec::with_capacity(out_frames * 2);
    for i in 0..out_frames {
        let pos = i as f64 / ratio;
        out.push(resampling::sinc_interpolate(
            &left[..],
            pos,
            cutoff_scale,
            IMPORT_SINC_HALF_WIDTH,
            None,
        ));
        out.push(resampling::sinc_interpolate(
            &right[..],
            pos,
            cutoff_scale,
            IMPORT_SINC_HALF_WIDTH,
            None,
        ));
    }
    out
}

/// How many source frames `load_audio_file_resampled_cancellable` feeds
/// the streaming resampler at a time (about a tenth of a second at
/// 44.1 kHz): the cancel-check granularity.
pub(super) const RESAMPLE_CHUNK_FRAMES: usize = 4096;

/// `resample_stereo_sinc` for audio that arrives in chunks: keeps the
/// last `IMPORT_SINC_HALF_WIDTH` source frames as history and holds back
/// output positions whose kernel would reach past the frames received so
/// far, so the result is sample-for-sample what the whole-buffer
/// reference produces (`streaming_resampler_matches_the_whole_buffer_
/// reference`). `finish` flushes the held-back frames once the total
/// length is known.
pub(crate) struct StreamingResampler {
    /// Output frames per source frame.
    ratio: f64,
    cutoff_scale: f32,
    left: Vec<f32>,
    right: Vec<f32>,
    /// Source frames drained from the front of `left`/`right` so far;
    /// output frame `n` sits at source position `n / ratio - dropped`.
    dropped: usize,
    /// Source frames received so far, drained or not.
    received: usize,
    emitted: usize,
}

impl StreamingResampler {
    pub(crate) fn new(src_rate: u32, target_rate: u32) -> Self {
        let ratio = target_rate as f64 / src_rate as f64;
        Self {
            ratio,
            cutoff_scale: (ratio as f32).min(1.0),
            left: Vec::new(),
            right: Vec::new(),
            dropped: 0,
            received: 0,
            emitted: 0,
        }
    }

    /// Whether `src_rate == target_rate`, in which case a caller can skip
    /// the resampler and pass samples straight through.
    pub(crate) fn is_identity(&self) -> bool {
        self.ratio == 1.0
    }

    /// Feeds `stereo` (interleaved) in and appends every output frame
    /// that is now fully computable to `out`.
    pub(crate) fn push(&mut self, stereo: &[f32], out: &mut Vec<f32>) {
        for [l, r] in stereo.as_chunks::<2>().0 {
            self.left.push(*l);
            self.right.push(*r);
        }
        self.received += stereo.len() / 2;
        // A kernel centered at `pos` reads up to `floor(pos) + half_width`.
        let limit = self.left.len() as f64 - IMPORT_SINC_HALF_WIDTH as f64 - 1.0;
        while self.next_pos() <= limit {
            self.emit_one(out);
        }
        // Drop history no future kernel can reach.
        let keep_from = (self.next_pos().floor() as usize).saturating_sub(IMPORT_SINC_HALF_WIDTH);
        if keep_from > 0 {
            self.left.drain(..keep_from);
            self.right.drain(..keep_from);
            self.dropped += keep_from;
        }
    }

    /// Emits the frames `push` held back, up to the whole-buffer
    /// reference's own count for the total input length.
    pub(crate) fn finish(&mut self, out: &mut Vec<f32>) {
        let total = (self.received as f64 * self.ratio).round() as usize;
        while self.emitted < total {
            self.emit_one(out);
        }
    }

    /// The next output frame's source position, in `left`/`right`'s
    /// current coordinates -- computed from the count, not accumulated,
    /// so it never drifts from the reference's `i / ratio`.
    fn next_pos(&self) -> f64 {
        self.emitted as f64 / self.ratio - self.dropped as f64
    }

    fn emit_one(&mut self, out: &mut Vec<f32>) {
        let pos = self.next_pos();
        out.push(resampling::sinc_interpolate(
            &self.left[..],
            pos,
            self.cutoff_scale,
            IMPORT_SINC_HALF_WIDTH,
            None,
        ));
        out.push(resampling::sinc_interpolate(
            &self.right[..],
            pos,
            self.cutoff_scale,
            IMPORT_SINC_HALF_WIDTH,
            None,
        ));
        self.emitted += 1;
    }
}

// Decoding lives in `crates/audio_decode`, shared with the Sampler and
// Drum Kit plugins.
pub(crate) use audio_decode::{decode_audio_file_cancellable, AudioFileDecoder, DECODE_CANCELLED};

/// Loads any supported audio file as stereo at `target_sample_rate`
/// (band-limited sinc conversion) so the callback never resamples.
pub fn load_audio_file_resampled(
    path: &Path,
    target_sample_rate: u32,
) -> Result<Arc<AudioBuffer>, String> {
    load_audio_file_resampled_cancellable(path, target_sample_rate, None)
}

/// `load_audio_file_resampled` that checks `cancel` between decode
/// packets and between resampler chunks; see `decode_audio_file_cancellable`.
pub fn load_audio_file_resampled_cancellable(
    path: &Path,
    target_sample_rate: u32,
    cancel: Option<&AtomicBool>,
) -> Result<Arc<AudioBuffer>, String> {
    load_resampled(path, target_sample_rate, cancel).map(|(buffer, _)| buffer)
}

/// What a file with `count` invalid samples (NaN, infinite or absurdly large, replaced by
/// silence at decode) is told to the user as.
pub(crate) fn invalid_samples_warning(path: &Path, count: u64) -> String {
    let name = path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into(),
    );
    format!("{name}: {count} invalid samples were replaced by silence.")
}

/// `load_audio_file_resampled` for a load the user asked for: the invalid samples decoding
/// replaced with silence go into `warnings`, naming the file.
pub(crate) fn load_audio_file_resampled_reporting(
    path: &Path,
    target_sample_rate: u32,
    warnings: &mut crate::load_safety::LoadWarnings,
) -> Result<Arc<AudioBuffer>, String> {
    let (buffer, invalid) = load_resampled(path, target_sample_rate, None)?;
    if invalid > 0 {
        warnings.push(invalid_samples_warning(path, invalid));
    }
    Ok(buffer)
}

/// The loaded buffer plus the count of invalid samples decoding replaced.
pub(crate) fn load_resampled(
    path: &Path,
    target_sample_rate: u32,
    cancel: Option<&AtomicBool>,
) -> Result<(Arc<AudioBuffer>, u64), String> {
    // A preset of an `.sf2` stands for the one sound a list plays for it.
    let (stereo_src, src_rate, invalid_samples) = match crate::file_kind::sf2_preset(path) {
        Some((file, preset)) => {
            let mut sf2 = sf2::Sf2::open(file)?;
            let index = sf2.find(preset).ok_or("it has no such preset")?;
            let (frames, rate) = sf2.preview(index)?;
            let stereo = frames.iter().flat_map(|&s| [f32::from(s) / 32768.0; 2]);
            (stereo.collect(), rate, 0)
        }
        None => {
            let decoded = decode_audio_file_cancellable(path, cancel)?;
            (
                decoded.samples,
                decoded.sample_rate,
                decoded.invalid_samples,
            )
        }
    };
    let frame_count_src = stereo_src.len() / 2;

    let resampled = if src_rate == target_sample_rate || frame_count_src == 0 {
        stereo_src
    } else {
        // Chunked through the streaming resampler so a cancel lands
        // between chunks rather than after the whole file.
        let mut resampler = StreamingResampler::new(src_rate, target_sample_rate);
        let mut out = Vec::with_capacity(
            (frame_count_src as f64 * target_sample_rate as f64 / src_rate as f64) as usize * 2 + 2,
        );
        for chunk in stereo_src.chunks(RESAMPLE_CHUNK_FRAMES * 2) {
            if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                return Err(DECODE_CANCELLED.to_string());
            }
            resampler.push(chunk, &mut out);
        }
        resampler.finish(&mut out);
        out
    };

    let frames = resampled.len() / 2;
    let buffer = Arc::new(AudioBuffer {
        samples: resampled,
        frames,
    });
    Ok((buffer, invalid_samples))
}

#[cfg(test)]
mod tests;
