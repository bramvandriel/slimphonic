//! A sound set loaded from its folder: the manifest, every distinct file decoded once on a few
//! threads, held as 16-bit (dithered from the decoder's float) with each loop levelled and
//! cross-faded.

use crate::equal_power::correlated_gains;
use crate::manifest::{Decay, Layer, LoopPoints, Manifest, NoiseSample, SetKind};
use crate::source::LoopedI16;
use decibel::db_to_gain_f64;
use dither::TpdfDither;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// Decode threads: the machine's parallelism, never more than this (B2's load-time budget).
const MAX_DECODE_THREADS: usize = 4;
/// The shortest cross-fade, for a seam that is nearly perfect: enough to round off a step.
const MIN_FADE_SECS: f32 = 0.005;
/// The `seam_mismatch` of two unrelated signals; at this the fade is half the loop.
const UNCORRELATED_MISMATCH: f32 = std::f32::consts::SQRT_2;

/// The window of the loop's own level estimate: far shorter than a beat of the strings (1.5 s
/// and more), long enough to average a low note's cycles out.
const LEVEL_WINDOW_SECS: f32 = 0.05;
/// The most a loop is turned up where its level dips, in dB: a dip is not turned up into the
/// recording's hiss (the loop's level is never taken below this share of its loudest).
const LEVEL_MAX_GAIN_DB: f64 = 10.0;
/// Whether each channel is divided by its own level (the stereo image then holds its balance
/// but each ear is levelled alone) or both by their joint level.
const LEVEL_PER_CHANNEL: bool = false;

/// How a loop is treated at load. The committed treatment is [`LoopTreatment::COMMITTED`];
/// the others exist so a test renders a before beside an after from one binary.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LoopTreatment {
    /// Whether the loop is levelled at all.
    pub level: bool,
    /// Levelled after the cross-fade (the seamless loop is what is levelled), or before it.
    pub fade_first: bool,
    pub per_channel: bool,
    pub max_gain_db: f64,
}

impl LoopTreatment {
    pub(crate) const COMMITTED: Self = Self {
        level: true,
        fade_first: true,
        per_channel: LEVEL_PER_CHANNEL,
        max_gain_db: LEVEL_MAX_GAIN_DB,
    };
}

#[derive(Debug)]
pub enum LoadError {
    /// The manifest is missing, unreadable or invalid (the text names its path and field).
    Manifest(String),
    /// One file of the set failed, or disagrees with the manifest.
    File { file: String, reason: String },
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LoadError::Manifest(text) => f.write_str(text),
            LoadError::File { file, reason } => write!(f, "{file}: {reason}"),
        }
    }
}

impl std::error::Error for LoadError {}

/// One file's audio: 16-bit, interleaved at `channels`, loop already cross-faded.
#[derive(Debug)]
pub struct Audio {
    pub channels: usize,
    pub frames: usize,
    pub samples: Box<[i16]>,
}

/// One sample of a root: the shared audio and what the manifest says about it.
#[derive(Debug, Clone)]
pub struct SetSample {
    /// Two samples that name the same file hold the same `Arc`.
    pub audio: Arc<Audio>,
    /// Linear make-up gain applied on top of the file; the 16-bit data is the file as is.
    pub gain: f32,
    pub loop_points: Option<LoopPoints>,
    pub decay: Option<Decay>,
    /// The power terms `[r1, r2]` of a brightness shelf on this sample (`manifest::Sample`).
    pub shelf_power: [f32; 2],
}

impl SetSample {
    /// The gain that keeps this layer's level under a shelf of `tilt_db` (over the first
    /// 200 ms).
    pub(crate) fn level_keep(&self, tilt_db: f64) -> f32 {
        let e = (db_to_gain_f64(tilt_db) - 1.0) as f32;
        let [r1, r2] = self.shelf_power;
        1.0 / (1.0 + 2.0 * e * r1 + e * e * r2).max(1e-6).sqrt()
    }

    /// A voice's source for one channel of this sample.
    pub fn source(&self, channel: usize) -> LoopedI16<'_> {
        LoopedI16::new(
            &self.audio.samples,
            self.audio.channels,
            channel,
            self.loop_points,
        )
    }
}

/// One mechanical noise: mono, 16-bit, played once from its first frame.
#[derive(Debug, Clone)]
pub struct SetNoise {
    pub audio: Arc<Audio>,
    pub gain: f32,
}

impl SetNoise {
    pub fn source(&self) -> LoopedI16<'_> {
        LoopedI16::new(&self.audio.samples, 1, 0, None)
    }
}

/// The set's mechanical noises (see `manifest::Noises`), the takes of every kind in one list.
#[derive(Debug)]
pub struct SetNoises {
    pub sample_rate: u32,
    pub samples: Vec<SetNoise>,
    /// Per release-noise key (ascending), the index into `samples`.
    pub release: Vec<(u8, usize)>,
    /// The pedal's takes, as indices into `samples`; the engine alternates them.
    pub pedal_down: Vec<usize>,
    pub pedal_up: Vec<usize>,
}

#[derive(Debug, Clone)]
pub struct SetRoot {
    pub midi: u8,
    pub cents: f32,
    /// A wind set's settling frame (`manifest::Root::settled`).
    pub settled: Option<u64>,
    /// One per layer, in layer order.
    pub samples: Vec<SetSample>,
    /// Per gap between neighbouring layers, the shelf in dB that takes the lower to the
    /// upper's brightness.
    pub gaps: Box<[f32]>,
    /// Per gap, the correlation of the two layers' first 200 ms.
    pub coherence: Box<[f32]>,
}

#[derive(Debug)]
pub struct SoundSet {
    pub name: String,
    pub kind: SetKind,
    pub sample_rate: u32,
    pub channels: usize,
    pub pre_roll_frames: u32,
    pub layers: Vec<Layer>,
    pub roots: Vec<SetRoot>,
    /// `None` for a set without noises.
    pub noises: Option<SetNoises>,
    /// Distinct files decoded (a file two layers share counts once).
    pub files_decoded: usize,
    /// Bytes of 16-bit audio held.
    pub bytes: usize,
}

impl SoundSet {
    /// Loads the set in `dir`: reads `manifest.json`, decodes every distinct file once and
    /// fails on the first (in manifest order) that cannot be read or disagrees with the
    /// manifest; never a partial set. Two loads of one folder are bit-identical.
    pub fn load(dir: &Path) -> Result<SoundSet, LoadError> {
        Self::load_with_threads(dir, MAX_DECODE_THREADS)
    }

    /// [`SoundSet::load`] with another loop treatment (tests only).
    #[cfg(test)]
    pub(crate) fn load_treated(dir: &Path, treat: &LoopTreatment) -> Result<SoundSet, LoadError> {
        Self::load_inner(dir, MAX_DECODE_THREADS, treat)
    }

    /// [`SoundSet::load`] on at most `max_threads` decode threads (the load-time measurement
    /// compares 1 with the default).
    pub fn load_with_threads(dir: &Path, max_threads: usize) -> Result<SoundSet, LoadError> {
        Self::load_inner(dir, max_threads, &LoopTreatment::COMMITTED)
    }

    fn load_inner(
        dir: &Path,
        max_threads: usize,
        treat: &LoopTreatment,
    ) -> Result<SoundSet, LoadError> {
        let manifest = Manifest::read(&dir.join("manifest.json")).map_err(LoadError::Manifest)?;
        let channels = manifest.channels as usize;
        // A wind loop is built steady, to whole periods: levelling would only move its overtones.
        let treat = &LoopTreatment {
            level: treat.level && manifest.kind != SetKind::Wind,
            ..*treat
        };

        // One entry per distinct file, in first-use order, with the loop its users agree on;
        // the noises' files (mono, their own rate, no loop) follow the notes'.
        let mut index: HashMap<&str, usize> = HashMap::new();
        let mut files: Vec<FileJob> = Vec::new();
        for sample in manifest.roots.iter().flat_map(|r| &r.samples) {
            let job = FileJob {
                name: &sample.file,
                frames: sample.frames,
                loop_points: sample.loop_points,
                channels,
                rate: manifest.sample_rate,
            };
            add_job(&mut index, &mut files, job)?;
        }
        let noise_samples: Vec<&NoiseSample> =
            manifest.noises.iter().flat_map(noise_files).collect();
        for n in &noise_samples {
            let job = FileJob {
                name: &n.file,
                frames: n.frames,
                loop_points: None,
                channels: 1,
                rate: manifest.noises.as_ref().map_or(0, |m| m.sample_rate),
            };
            add_job(&mut index, &mut files, job)?;
        }

        let decoded = decode_all(dir, &files, max_threads, treat);
        let mut audio: Vec<Arc<Audio>> = Vec::with_capacity(files.len());
        for (result, job) in decoded.into_iter().zip(&files) {
            match result {
                Ok(a) => audio.push(Arc::new(a)),
                Err(reason) => {
                    return Err(LoadError::File {
                        file: dir.join(job.name).display().to_string(),
                        reason,
                    })
                }
            }
        }

        let roots = manifest
            .roots
            .iter()
            .map(|root| SetRoot {
                midi: root.midi,
                cents: root.cents,
                settled: root.settled,
                gaps: root
                    .samples
                    .iter()
                    .filter_map(|s| s.tilt_to_next_db)
                    .collect(),
                coherence: root
                    .samples
                    .iter()
                    .filter_map(|s| s.coherence_to_next)
                    .collect(),
                samples: root
                    .samples
                    .iter()
                    .map(|s| SetSample {
                        audio: audio[index[s.file.as_str()]].clone(),
                        gain: s.gain,
                        loop_points: s.loop_points,
                        decay: s.decay,
                        shelf_power: s.shelf_power,
                    })
                    .collect(),
            })
            .collect();
        let noises = manifest.noises.as_ref().map(|n| {
            let take = |s: &NoiseSample| SetNoise {
                audio: audio[index[s.file.as_str()]].clone(),
                gain: s.gain,
            };
            // The same order `noise_files` walked: release keys, pedal down, pedal up.
            let mut samples = Vec::new();
            let mut add = |s: &NoiseSample| {
                samples.push(take(s));
                samples.len() - 1
            };
            let release = n.release.iter().map(|r| (r.midi, add(&r.sample))).collect();
            let pedal_down = n.pedal_down.iter().map(&mut add).collect();
            let pedal_up = n.pedal_up.iter().map(&mut add).collect();
            SetNoises {
                sample_rate: n.sample_rate,
                samples,
                release,
                pedal_down,
                pedal_up,
            }
        });
        Ok(SoundSet {
            name: manifest.name,
            kind: manifest.kind,
            sample_rate: manifest.sample_rate,
            channels,
            pre_roll_frames: manifest.pre_roll_frames,
            layers: manifest.layers,
            roots,
            noises,
            files_decoded: audio.len(),
            bytes: audio.iter().map(|a| a.samples.len() * 2).sum(),
        })
    }
}

/// One file to decode and what the manifest says about it.
struct FileJob<'a> {
    name: &'a str,
    frames: u64,
    loop_points: Option<LoopPoints>,
    channels: usize,
    rate: u32,
}

/// Adds `job` unless its file is already there; two users of one file must agree on it.
fn add_job<'a>(
    index: &mut HashMap<&'a str, usize>,
    files: &mut Vec<FileJob<'a>>,
    job: FileJob<'a>,
) -> Result<(), LoadError> {
    match index.get(job.name) {
        Some(&i) => {
            let first = &files[i];
            if first.loop_points != job.loop_points
                || first.frames != job.frames
                || first.channels != job.channels
            {
                return Err(LoadError::File {
                    file: job.name.into(),
                    reason: "shared by samples with different frames, loops or channels".into(),
                });
            }
        }
        None => {
            index.insert(job.name, files.len());
            files.push(job);
        }
    }
    Ok(())
}

/// Every noise sample of the manifest in the order the set indexes them.
fn noise_files(n: &crate::manifest::Noises) -> impl Iterator<Item = &NoiseSample> {
    n.release
        .iter()
        .map(|r| &r.sample)
        .chain(&n.pedal_down)
        .chain(&n.pedal_up)
}

/// Decodes every file on up to `max_threads` scoped threads (never more than the machine's
/// parallelism); the results keep the order of `files`, whatever order the threads finish in.
fn decode_all(
    dir: &Path,
    files: &[FileJob],
    max_threads: usize,
    treat: &LoopTreatment,
) -> Vec<Result<Audio, String>> {
    let threads = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .clamp(1, max_threads.max(1))
        .min(files.len());
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<Option<Result<Audio, String>>>> =
        Mutex::new((0..files.len()).map(|_| None).collect());
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(job) = files.get(i) else {
                    break;
                };
                let one = decode_one(&dir.join(job.name), job, treat);
                results.lock().unwrap_or_else(|e| e.into_inner())[i] = Some(one);
            });
        }
    });
    results
        .into_inner()
        .unwrap_or_else(|e| e.into_inner())
        .into_iter()
        .map(|r| r.unwrap_or_else(|| Err("not decoded".into())))
        .collect()
}

fn decode_one(path: &Path, job: &FileJob, treat: &LoopTreatment) -> Result<Audio, String> {
    let channels = job.channels;
    let mut decoded = audio_decode::decode_mono_or_stereo(path)?;
    if decoded.channels as usize != channels {
        return Err(format!(
            "has {} channels, the manifest says {channels}",
            decoded.channels
        ));
    }
    if decoded.sample_rate != job.rate {
        return Err(format!(
            "is {} Hz, the manifest says {}",
            decoded.sample_rate, job.rate
        ));
    }
    if decoded.invalid_samples > 0 {
        return Err(format!(
            "holds {} invalid samples (NaN, infinite or absurdly large)",
            decoded.invalid_samples
        ));
    }
    let frames = decoded.samples.len() / channels;
    if frames as u64 != job.frames {
        return Err(format!(
            "has {frames} frames, the manifest says {}",
            job.frames
        ));
    }
    if let Some(l) = job.loop_points {
        let fade = fade_frames(&l, job.rate);
        // Levelled after the fade: the fade replaces the loop's last stretch with a blend of
        // audio from before the loop, which only the seamless loop's own level accounts for.
        if treat.level && !treat.fade_first {
            level_loop(&mut decoded.samples, channels, &l, job.rate, treat);
        }
        cross_fade_loop(&mut decoded.samples, channels, &l, fade);
        if treat.level && treat.fade_first {
            level_loop(&mut decoded.samples, channels, &l, job.rate, treat);
        }
    }
    Ok(Audio {
        channels,
        frames,
        samples: to_i16(&decoded.samples, channels, file_seed(job.name)),
    })
}

/// Divides the loop span by its own smoothed level (rms over about `LEVEL_WINDOW_SECS`, both
/// channels together so the stereo image stays, or each alone), normalised to the level at the
/// loop's start: each lap then repeats a steady stretch, with none of the note's beat or slope
/// in it, and the engine's decay model alone carries the level. The window runs round the loop,
/// so the level at its end meets the level at its start and the gain has no step at the wrap
/// (which holds once the loop is cross-faded). A loop shorter than two windows is left as it is.
pub(crate) fn level_loop(
    samples: &mut [f32],
    channels: usize,
    l: &LoopPoints,
    rate: u32,
    treat: &LoopTreatment,
) {
    let Some(gains) = level_gains(samples, channels, l, rate, treat) else {
        return;
    };
    let start = l.start as usize * channels;
    for (x, g) in samples[start..].iter_mut().zip(gains) {
        *x *= g;
    }
}

/// The gain `level_loop` applies to every sample of the loop span (interleaved like the
/// samples); `None` where it leaves the loop alone.
pub(crate) fn level_gains(
    samples: &[f32],
    channels: usize,
    l: &LoopPoints,
    rate: u32,
    treat: &LoopTreatment,
) -> Option<Vec<f32>> {
    let (start, end) = (l.start as usize, l.end as usize);
    let len = end - start;
    let window = (LEVEL_WINDOW_SECS * rate as f32) as usize;
    // Two box passes of half the window make a triangle, which keeps a low note's own 2f
    // ripple out of the level (one box leaves about 1 % of it).
    let half = window / 4;
    if half == 0 || len < 2 * window || channels == 0 {
        return None;
    }
    let share = 10f64.powf(-treat.max_gain_db / 20.0);
    let groups = if treat.per_channel { channels } else { 1 };
    let per_group = channels / groups;
    let mut gains = vec![1.0f32; len * channels];
    for g in 0..groups {
        let mine = g * per_group..(g + 1) * per_group;
        let mut power: Vec<f64> = (0..len)
            .map(|i| {
                samples[(start + i) * channels..(start + i + 1) * channels][mine.clone()]
                    .iter()
                    .map(|&x| f64::from(x) * f64::from(x))
                    .sum()
            })
            .collect();
        for _ in 0..2 {
            power = circular_box(&power, half);
        }
        let level: Vec<f64> = power.iter().map(|p| p.max(0.0).sqrt()).collect();
        let loudest = level.iter().copied().fold(0.0, f64::max);
        let floor = (loudest * share).max(1e-12);
        let at_start = level[0].max(floor);
        for (i, &lv) in level.iter().enumerate() {
            let gain = (at_start / lv.max(floor)) as f32;
            gains[i * channels + mine.start..i * channels + mine.end].fill(gain);
        }
    }
    Some(gains)
}

/// The mean of `x` over `2 * half + 1` frames around each frame, the ends wrapping round.
fn circular_box(x: &[f64], half: usize) -> Vec<f64> {
    let n = x.len() as isize;
    let h = half as isize;
    let at = |i: isize| x[i.rem_euclid(n) as usize];
    let mut sum: f64 = (-h..=h).map(at).sum();
    let mut out = Vec::with_capacity(x.len());
    for i in 0..n {
        out.push(sum / (2 * half + 1) as f64);
        sum += at(i + h + 1) - at(i - h);
    }
    out
}

/// Length of the loop's cross-fade in frames: half the loop for an unrelated seam, growing
/// with `seam_mismatch`, never below `MIN_FADE_SECS`, never more than half the loop (the
/// faded span must not meet the audio it fades from) nor than the audio before the loop's
/// start (that is what the end fades into).
pub(crate) fn fade_frames(l: &LoopPoints, sample_rate: u32) -> usize {
    let len = (l.end - l.start) as usize;
    let wanted = (len as f32 * 0.5 * (l.seam_mismatch / UNCORRELATED_MISMATCH).min(1.0)) as usize;
    let floor = (MIN_FADE_SECS * sample_rate as f32) as usize;
    wanted.max(floor).min(len / 2).min(l.start as usize)
}

/// Cross-fade of the loop's last `fade` frames into the `fade` frames before its start, so the
/// last frame equals the one before the start and the wrap to the start is as continuous as
/// the recording itself. Equal-power for the correlation the seam measured: the weights are
/// cos and sin, divided by `sqrt(1 + rho sin 2t)`, the power of that blend of two signals
/// correlated by `rho` (the manifest's `seam_mismatch` m gives `rho = 1 - m^2 / 2`), so a
/// loose seam neither dips nor swells where the two overlap.
pub(crate) fn cross_fade_loop(samples: &mut [f32], channels: usize, l: &LoopPoints, fade: usize) {
    let (start, end) = (l.start as usize, l.end as usize);
    let rho = (1.0 - l.seam_mismatch * l.seam_mismatch / 2.0).clamp(0.0, 1.0);
    for k in 0..fade {
        let angle = (k + 1) as f32 / fade as f32 * std::f32::consts::FRAC_PI_2;
        let (out_gain, in_gain) = correlated_gains(angle, rho);
        for c in 0..channels {
            let faded = (end - fade + k) * channels + c;
            let before = (start - fade + k) * channels + c;
            samples[faded] = samples[faded] * out_gain + samples[before] * in_gain;
        }
    }
}

/// A fixed seed from the file's name, so two loads dither identically.
fn file_seed(name: &str) -> u32 {
    name.bytes().fold(0x811c_9dc5u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
    })
}

/// Float to 16-bit through TPDF dither, one generator per channel.
fn to_i16(samples: &[f32], channels: usize, seed: u32) -> Box<[i16]> {
    let mut dithers: Vec<TpdfDither> = (0..channels as u32)
        .map(|c| TpdfDither::new(seed.wrapping_add(c.wrapping_mul(0x9e37_79b9))))
        .collect();
    samples
        .iter()
        .enumerate()
        .map(|(i, &x)| {
            let d = dithers[i % channels].sample(16);
            ((x + d) * 32768.0).round().clamp(-32768.0, 32767.0) as i16
        })
        .collect()
}
