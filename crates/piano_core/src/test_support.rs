//! Synthetic sets for the tests: a few short WAV files and the manifest that describes them,
//! written into a `TestDir`, plus the wrap-level measurement the real-set run shares.

use crate::manifest::{
    Decay, Layer, LoopPoints, Manifest, NoiseSample, Noises, ReleaseNoise, Root, Sample, SetKind,
};
use crate::set::SetSample;
use crate::voice::Role;
use resampling::PlaybackSource;
use std::path::Path;

/// A decay so slow that a test's tone does not change over its length.
pub const STEADY: Decay = Decay {
    a: 1.0,
    tau1_secs: 1e6,
    tau2_secs: 1e6,
    from_strike: false,
};

pub struct SampleSpec {
    pub file: &'static str,
    /// Interleaved float audio.
    pub audio: Vec<f32>,
    pub loop_points: Option<LoopPoints>,
}

pub fn tone(frames: usize, channels: usize, rate: u32, hz: f32, amp: f32) -> Vec<f32> {
    (0..frames * channels)
        .map(|i| {
            let t = (i / channels) as f32 / rate as f32;
            let phase = if i % channels == 0 { 0.0 } else { 1.0 };
            amp * (std::f32::consts::TAU * hz * t + phase).sin()
        })
        .collect()
}

pub fn noise(frames: usize, seed: u32, amp: f32) -> Vec<f32> {
    let mut s = seed.max(1);
    (0..frames)
        .map(|_| {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            amp * ((s as f32 / u32::MAX as f32) * 2.0 - 1.0)
        })
        .collect()
}

/// Writes `manifest.json` and every distinct file of `roots` (one `Vec<SampleSpec>` per root,
/// one spec per layer; root `i` is MIDI `40 + 12 i`). Specs sharing a file name share one file.
pub fn write_set(dir: &Path, rate: u32, channels: u16, roots: Vec<Vec<SampleSpec>>) {
    let layers = roots[0].len();
    let mut written: Vec<&str> = Vec::new();
    let mut manifest_roots = Vec::new();
    for (r, specs) in roots.iter().enumerate() {
        let mut samples = Vec::new();
        for spec in specs {
            if !written.contains(&spec.file) {
                written.push(spec.file);
                wav_writer::write_wav_f32(&dir.join(spec.file), channels, rate, &spec.audio)
                    .expect("write a test file");
            }
            samples.push(Sample::new(
                spec.file.into(),
                (spec.audio.len() / channels as usize) as u64,
                1.5,
                spec.loop_points,
                Some(STEADY),
            ));
        }
        manifest_roots.push(Root {
            midi: 40 + 12 * r as u8,
            cents: 0.0,
            samples,
        });
    }
    let mut manifest = Manifest {
        version: crate::manifest::VERSION,
        name: "synthetic".into(),
        kind: SetKind::Grand,
        sample_rate: rate,
        channels,
        codec: "wav".into(),
        pre_roll_frames: 0,
        layers: (0..layers)
            .map(|i| Layer {
                source_layer: i as u32,
                level_db: -10.0,
                velocity_centre: 30 * (i as u8 + 1),
            })
            .collect(),
        roots: manifest_roots,
        noises: None,
    };
    // The numbers the set builder measures: the layer trim in the gains, the tilts, the
    // coherences. A deliberately broken set does not load, and then keeps its neutral manifest
    // for the test that wants the failure.
    let _ = crate::balance::write_balanced(dir, &mut manifest);
}

fn rms_db(sum_squares: f64, count: usize) -> f64 {
    10.0 * (sum_squares / count.max(1) as f64).max(1e-30).log10()
}

/// The mean power of the loop (channel 0), in dB.
fn loop_db(source: &dyn PlaybackSource, l: &LoopPoints) -> f64 {
    let sum: f64 = (l.start as i64..l.end as i64)
        .map(|i| f64::from(source.read(i, None)).powi(2))
        .sum();
    rms_db(sum, (l.end - l.start) as usize)
}

/// Power of channel 0 over `from..to` read through the wrap, in dB.
fn window_db(source: &dyn PlaybackSource, from: i64, to: i64) -> f64 {
    let sum: f64 = (from..to)
        .map(|i| f64::from(source.read(i, None)).powi(2))
        .sum();
    rms_db(sum, (to - from) as usize)
}

/// The 20 ms RMS around the loop's wrap against the loop's mean RMS, in dB (negative: a dip).
/// `None` for a sample without a loop or a loop shorter than the window.
pub fn wrap_level_db(sample: &SetSample, rate: u32) -> Option<f64> {
    let l = sample.loop_points?;
    let half = (rate as i64 / 100).max(1);
    if (l.end - l.start) as i64 <= 2 * half {
        return None;
    }
    let source = sample.source(0);
    let end = l.end as i64;
    Some(window_db(&source, end - half, end + half) - loop_db(&source, &l))
}

/// The same, for the most deviating 20 ms window anywhere from the fade's start to its end
/// (steps of 5 ms); the dB with the largest magnitude.
pub fn worst_window_db(sample: &SetSample, rate: u32, fade: usize) -> Option<f64> {
    let l = sample.loop_points?;
    let window = (rate as i64 / 50).max(1);
    if (l.end - l.start) as i64 <= window {
        return None;
    }
    let source = sample.source(0);
    let mean = loop_db(&source, &l);
    let step = (rate as i64 / 200).max(1);
    let end = l.end as i64;
    let mut from = end - fade as i64 - window / 2;
    let mut worst = 0.0f64;
    while from <= end {
        let d = window_db(&source, from, from + window) - mean;
        if d.abs() > worst.abs() {
            worst = d;
        }
        from += step;
    }
    Some(worst)
}

/// The loop's own spread: the lowest and highest 20 ms window (steps of 5 ms) in the part the
/// fade does not touch, in dB against the loop's mean. A wrap inside this range is as steady
/// as the recording itself.
pub fn natural_range_db(sample: &SetSample, rate: u32, fade: usize) -> Option<(f64, f64)> {
    let l = sample.loop_points?;
    let window = (rate as i64 / 50).max(1);
    let (from, to) = (l.start as i64, l.end as i64 - fade as i64);
    if to - from <= window {
        return None;
    }
    let source = sample.source(0);
    let mean = loop_db(&source, &l);
    let step = (rate as i64 / 200).max(1);
    let (mut lo, mut hi) = (f64::MAX, f64::MIN);
    let mut at = from;
    while at + window <= to {
        let d = window_db(&source, at, at + window) - mean;
        lo = lo.min(d);
        hi = hi.max(d);
        at += step;
    }
    Some((lo, hi))
}

/// A set of looped tones (up to 4 roots and 4 layers), root `r` at MIDI `40 + 12 r`. The
/// layers of a root play one tone at one level unless `layer_amps` says otherwise, as the real
/// grand's files, level-equalised per layer, do; each layer has its own file.
pub struct ToneSet {
    pub rate: u32,
    pub channels: u16,
    pub roots: usize,
    pub layers: usize,
    pub amp: f32,
    /// A factor on `amp` per layer; missing ones are 1.
    pub layer_amps: Vec<f32>,
    /// One pitch for every root; `None` is each root's equal-tempered pitch plus its `cents`.
    pub hz: Option<f32>,
    /// Each root's own deviation from equal temperament; missing ones are 0.
    pub cents: Vec<f32>,
    pub secs: f32,
    pub looped: bool,
    pub noises: Option<NoiseSpec>,
}

/// The mechanical noises of a synthetic set: mono tones that fall to silence, one per release
/// key and `takes` for each pedal noise, at tones that tell the kinds apart; take `i` of a
/// pedal noise is `1 + i` times as loud, so the alternation shows.
pub struct NoiseSpec {
    pub rate: u32,
    pub release_keys: Vec<u8>,
    pub takes: usize,
    pub secs: f32,
    pub amp: f32,
}

impl NoiseSpec {
    pub const RELEASE_HZ: f32 = 2000.0;
    pub const DOWN_HZ: f32 = 700.0;
    pub const UP_HZ: f32 = 1300.0;

    pub fn new(rate: u32, release_keys: &[u8]) -> Self {
        Self {
            rate,
            release_keys: release_keys.to_vec(),
            takes: 1,
            secs: 0.3,
            amp: 0.5,
        }
    }

    /// Writes the files into `dir` and returns the manifest part.
    fn write(&self, dir: &Path) -> Noises {
        let frames = (self.secs * self.rate as f32) as usize;
        let one = |name: String, hz: f32, amp: f32| {
            let mut audio = tone(frames, 1, self.rate, hz, amp);
            for (i, s) in audio.iter_mut().enumerate() {
                *s *= 1.0 - i as f32 / frames as f32;
            }
            wav_writer::write_wav_f32(&dir.join(&name), 1, self.rate, &audio)
                .expect("write a noise file");
            NoiseSample {
                file: name,
                frames: frames as u64,
                gain: 1.0,
            }
        };
        Noises {
            sample_rate: self.rate,
            release: self
                .release_keys
                .iter()
                .map(|&k| ReleaseNoise {
                    midi: k,
                    sample: one(format!("rel{k}.wav"), Self::RELEASE_HZ, self.amp),
                })
                .collect(),
            pedal_down: (0..self.takes)
                .map(|i| {
                    one(
                        format!("down{i}.wav"),
                        Self::DOWN_HZ,
                        self.amp * (1 + i) as f32,
                    )
                })
                .collect(),
            pedal_up: (0..self.takes)
                .map(|i| one(format!("up{i}.wav"), Self::UP_HZ, self.amp * (1 + i) as f32))
                .collect(),
        }
    }
}

const TONE_FILES: [[&str; 4]; 4] = [
    ["r0l0.wav", "r0l1.wav", "r0l2.wav", "r0l3.wav"],
    ["r1l0.wav", "r1l1.wav", "r1l2.wav", "r1l3.wav"],
    ["r2l0.wav", "r2l1.wav", "r2l2.wav", "r2l3.wav"],
    ["r3l0.wav", "r3l1.wav", "r3l2.wav", "r3l3.wav"],
];

impl ToneSet {
    pub fn new(rate: u32, channels: u16, roots: usize, layers: usize) -> Self {
        Self {
            rate,
            channels,
            roots,
            layers,
            amp: 0.25,
            layer_amps: Vec::new(),
            hz: None,
            cents: Vec::new(),
            secs: 0.5,
            looped: true,
            noises: None,
        }
    }

    fn root_cents(&self, r: usize) -> f32 {
        self.cents.get(r).copied().unwrap_or(0.0)
    }

    /// Writes the set into a scratch folder, lets `patch` edit its manifest, loads it and
    /// removes the folder.
    pub fn load(&self, patch: impl FnOnce(&mut Manifest)) -> std::sync::Arc<crate::SoundSet> {
        let dir = test_tmp::TestDir::new("piano-tones");
        let frames = (self.secs * self.rate as f32) as usize;
        let loop_start = self.rate as u64 / 10;
        let roots = (0..self.roots)
            .map(|r| {
                let midi = 40.0 + 12.0 * r as f32;
                let hz = self.hz.unwrap_or_else(|| {
                    440.0 * 2f32.powf((midi - 69.0 + self.root_cents(r) / 100.0) / 12.0)
                });
                (0..self.layers)
                    .map(|l| SampleSpec {
                        file: TONE_FILES[r][l],
                        audio: tone(
                            frames,
                            self.channels as usize,
                            self.rate,
                            hz,
                            self.amp * self.layer_amps.get(l).copied().unwrap_or(1.0),
                        ),
                        loop_points: self.looped.then_some(LoopPoints {
                            start: loop_start,
                            end: frames as u64,
                            seam_mismatch: 0.1,
                        }),
                    })
                    .collect()
            })
            .collect();
        write_set(dir.path(), self.rate, self.channels, roots);
        let path = dir.join("manifest.json");
        let mut manifest = Manifest::read(&path).expect("read the manifest back");
        for (r, root) in manifest.roots.iter_mut().enumerate() {
            root.cents = self.root_cents(r);
        }
        manifest.noises = self.noises.as_ref().map(|n| n.write(dir.path()));
        patch(&mut manifest);
        manifest.write(&path).expect("write the patched manifest");
        std::sync::Arc::new(crate::SoundSet::load(dir.path()).expect("the tone set loads"))
    }
}

/// A block of `frames` from `engine`, both channels.
pub fn render(engine: &mut crate::Engine, frames: usize) -> (Vec<f32>, Vec<f32>) {
    let (mut left, mut right) = (vec![0.0; frames], vec![0.0; frames]);
    engine.render(&mut left, &mut right);
    (left, right)
}

/// A mono sum of sines: `(hz, amplitude, phase)` each.
pub fn partials(frames: usize, rate: u32, parts: &[(f64, f64, f64)]) -> Vec<f32> {
    (0..frames)
        .map(|i| {
            let t = i as f64 / f64::from(rate);
            parts
                .iter()
                .map(|&(hz, amp, phase)| amp * (std::f64::consts::TAU * hz * t + phase).sin())
                .sum::<f64>() as f32
        })
        .collect()
}

/// A seeded stream of phases in 0..TAU.
pub fn phases(seed: u32, count: usize) -> Vec<f64> {
    noise(count, seed, 0.5)
        .iter()
        .map(|&x| (f64::from(x) + 0.5) * std::f64::consts::TAU)
        .collect()
}

/// One root (MIDI 40, looped from 0.1 s) of a mono set whose layer `i` plays `audio[i]` from
/// `files[i]` (equal names share one file) and stands at velocity `centres[i]`.
pub fn load_layers(
    rate: u32,
    centres: &[u8],
    files: &[&'static str],
    audio: Vec<Vec<f32>>,
) -> std::sync::Arc<crate::SoundSet> {
    let dir = test_tmp::TestDir::new("piano-layers");
    let specs = files
        .iter()
        .zip(audio)
        .map(|(&file, audio)| SampleSpec {
            loop_points: Some(LoopPoints {
                start: u64::from(rate) / 10,
                end: audio.len() as u64,
                seam_mismatch: 0.1,
            }),
            file,
            audio,
        })
        .collect();
    write_set(dir.path(), rate, 1, vec![specs]);
    let path = dir.join("manifest.json");
    let mut manifest = Manifest::read(&path).expect("read the manifest back");
    for (layer, &centre) in manifest.layers.iter_mut().zip(centres) {
        layer.velocity_centre = centre;
    }
    manifest.write(&path).expect("write the patched manifest");
    std::sync::Arc::new(crate::SoundSet::load(dir.path()).expect("the layered set loads"))
}

/// The mean power of `x` in dB.
pub fn level_db(x: &[f32]) -> f64 {
    10.0 * (x.iter().map(|&s| f64::from(s).powi(2)).sum::<f64>() / x.len() as f64).log10()
}

/// The spectral centroid in Hz of the first 8192 frames of `x`, Hann-windowed.
pub fn centroid(x: &[f32], rate: u32) -> f64 {
    let window = fft::hann_window(8192);
    let power =
        fft::power_spectrum_with_twiddles(&x[..8192], &window, &fft::precompute_twiddles(8192));
    let (mut sum, mut weighted) = (0.0, 0.0);
    for (bin, &p) in power.iter().enumerate() {
        sum += f64::from(p);
        weighted += f64::from(p) * bin as f64 * f64::from(rate) / 8192.0;
    }
    weighted / sum
}

/// The largest step between neighbouring values (`relative`: as a fraction of the value) and
/// the velocity it follows, for values taken at velocities 1, 2, ...
pub fn largest_step(values: &[f64], relative: bool) -> (f64, usize) {
    values
        .windows(2)
        .enumerate()
        .map(|(i, w)| {
            let d = if relative {
                (w[1] / w[0] - 1.0).abs()
            } else {
                w[1] - w[0]
            };
            (d, i + 1)
        })
        .max_by(|a, b| a.0.abs().total_cmp(&b.0.abs()))
        .unwrap()
}

/// The decay level at `t` seconds, as the manifest states it.
pub fn decay_level(d: &Decay, t: f64) -> f64 {
    f64::from(d.a) * (-t / f64::from(d.tau1_secs)).exp()
        + (1.0 - f64::from(d.a)) * (-t / f64::from(d.tau2_secs)).exp()
}

/// A mono set of two layers (one file) at MIDI 40, the tone `audio` looped from `loop_start`
/// to its end, with `decay` in the manifest.
pub fn load_looped(
    rate: u32,
    audio: Vec<f32>,
    loop_start: u64,
    decay: Option<Decay>,
) -> std::sync::Arc<crate::SoundSet> {
    let dir = test_tmp::TestDir::new("piano-looped");
    let spec = |audio: Vec<f32>| SampleSpec {
        file: "a.wav",
        loop_points: Some(LoopPoints {
            start: loop_start,
            end: audio.len() as u64,
            seam_mismatch: 0.1,
        }),
        audio,
    };
    write_set(
        dir.path(),
        rate,
        1,
        vec![vec![spec(audio.clone()), spec(audio)]],
    );
    let path = dir.join("manifest.json");
    let mut manifest = Manifest::read(&path).expect("read the manifest back");
    for s in &mut manifest.roots[0].samples {
        s.decay = decay;
    }
    manifest.write(&path).expect("write the patched manifest");
    std::sync::Arc::new(crate::SoundSet::load(dir.path()).expect("the looped set loads"))
}

/// A note as the builder writes it for an unflattened loop: a tone whose level before
/// `loop_start` follows the decay and holds the level it has there across the loop span, so the
/// engine's `decay(t) / decay(t_start)` gives back the decay.
pub fn flattened_tone(rate: u32, secs: f64, hz: f64, loop_start: u64, d: &Decay) -> Vec<f32> {
    let held = decay_level(d, loop_start as f64 / f64::from(rate));
    (0..(secs * f64::from(rate)) as usize)
        .map(|i| {
            let t = i as f64 / f64::from(rate);
            let level = if (i as u64) < loop_start {
                decay_level(d, t)
            } else {
                held
            };
            (0.5 * level * (std::f64::consts::TAU * hz * t).sin()) as f32
        })
        .collect()
}

/// How the tests look at the engine's voices: counting, through the one test-only view
/// (`Engine::voices`, `Engine::noise_bank`).
impl crate::Engine {
    /// The voices of `key` that still count, in `role`.
    fn counted(&self, key: u8, role: Role) -> impl Iterator<Item = &crate::voice::Voice> {
        self.voices()
            .iter()
            .filter(move |v| v.key == key && v.counted_role() == Some(role))
    }

    /// The voices sounding for `key` (two for a blend pair), unison voices apart.
    pub fn voices_of(&self, key: u8) -> usize {
        self.counted(key, Role::Main).count() + self.counted(key, Role::Far).count()
    }

    /// The unison voices sounding for `key`.
    pub fn unisons_of(&self, key: u8) -> usize {
        self.counted(key, Role::Unison).count()
    }

    /// Unison voices still in a slot, a fading one included.
    pub fn unison_active_slots(&self) -> usize {
        self.voices()
            .iter()
            .filter(|v| v.active && v.role == Role::Unison)
            .count()
    }

    /// The root and layer `key`'s unison voice reads, `None` without one.
    pub fn unison_source(&self, key: u8) -> Option<(usize, usize)> {
        self.counted(key, Role::Unison)
            .next()
            .map(|v| (v.root, v.layer))
    }

    /// The notes of `key` still counted (a blend pair is one).
    pub fn notes_of(&self, key: u8) -> usize {
        self.counted(key, Role::Main).count()
    }

    /// Mechanical noises sounding (a fading one not counted).
    pub fn noise_voices(&self) -> usize {
        self.noise_bank()
            .map_or(0, crate::noise::NoiseBank::sounding)
    }

    /// Noise voices still in a slot, a fading one included.
    pub fn noise_slots(&self) -> usize {
        self.noise_bank()
            .map_or(0, crate::noise::NoiseBank::slots_in_use)
    }

    /// Whether the resonance bank rings nothing.
    pub fn resonance_asleep(&self) -> bool {
        self.resonance.is_asleep()
    }
}
