//! The synthetic sound sets the plugin's tests play (a grand, an upright, an electric and a harpsichord): written
//! once per test process, decoded into memory and their folders removed at once, so the parallel
//! tests share them and nothing is left on disk.

use crate::loader::{LoadFailure, Sets};
use piano_core::balance::write_balanced;
use piano_core::manifest::{
    Decay, Layer, LoopPoints, Manifest, NoiseSample, Noises, ReleaseNoise, Root, Sample, SetKind,
    VERSION,
};
use piano_core::SoundSet;
use std::cell::Cell;
use std::path::Path;
use std::sync::{Arc, OnceLock};

const RATE: u32 = 48_000;
const FRAMES: usize = RATE as usize / 2;
const ROOTS: usize = 4;
const LAYERS: usize = 2;

thread_local! {
    /// A real `sounds/` folder for instances made on this thread (the `#[ignore]` end-to-end
    /// test); the synthetic set otherwise.
    pub(crate) static REAL_SOUNDS: std::cell::RefCell<Option<std::path::PathBuf>> =
        const { std::cell::RefCell::new(None) };

    /// Makes `loader::load_sets` find nothing, for instances made on this thread.
    pub(crate) static NO_SET: Cell<bool> = const { Cell::new(false) };

    /// Gives every set the same mechanical noises, for instances made on this thread.
    pub(crate) static NOISES: Cell<bool> = const { Cell::new(false) };

    /// Makes only the grand set missing, for instances made on this thread.
    pub(crate) static NO_GRAND: Cell<bool> = const { Cell::new(false) };

    /// Makes only the upright set missing, for instances made on this thread.
    pub(crate) static NO_UPRIGHT: Cell<bool> = const { Cell::new(false) };

    /// Makes only the electric set missing, for instances made on this thread.
    pub(crate) static NO_ELECTRIC: Cell<bool> = const { Cell::new(false) };

    /// Makes only the harpsichord set missing, for instances made on this thread.
    pub(crate) static NO_HARPSICHORD: Cell<bool> = const { Cell::new(false) };
}

/// Which of the four sounds a synthetic set stands for. The upright is a grand-kind set a fifth
/// up and the harpsichord one an octave up, so the tests can tell their notes apart.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Flavour {
    Grand,
    Upright,
    Electric,
    Harpsichord,
}

impl Flavour {
    fn kind(self) -> SetKind {
        match self {
            Flavour::Electric => SetKind::Electric,
            Flavour::Harpsichord => SetKind::Harpsichord,
            _ => SetKind::Grand,
        }
    }
}

/// The flags that make one set missing, in sound order.
pub(crate) fn missing_flags() -> [&'static std::thread::LocalKey<Cell<bool>>; 4] {
    [&NO_GRAND, &NO_UPRIGHT, &NO_ELECTRIC, &NO_HARPSICHORD]
}

/// The test sets (one shared decode per process): a stereo grand, a stereo upright, a mono
/// electric piano and a stereo harpsichord, or failures while this thread asked for none.
pub(crate) fn shared_sets() -> Sets {
    static SETS: [OnceLock<Arc<SoundSet>>; 8] = [const { OnceLock::new() }; 8];
    let failure = || LoadFailure {
        path: "no-sounds".into(),
        reason: "the test asked for no set".into(),
        refused: None,
    };
    if NO_SET.with(Cell::get) {
        return Sets::all_failed(&failure());
    }
    if let Some(sounds) = REAL_SOUNDS.with_borrow(Clone::clone) {
        return crate::loader::load_sets_in(&sounds);
    }
    let noisy = NOISES.with(Cell::get);
    let set = |flavour: Flavour, missing: &'static std::thread::LocalKey<Cell<bool>>| {
        if missing.with(Cell::get) {
            return Err(failure());
        }
        let i = 4 * usize::from(noisy) + flavour as usize;
        Ok(SETS[i].get_or_init(|| build(flavour, noisy)).clone())
    };
    Sets {
        sets: [
            set(Flavour::Grand, &NO_GRAND),
            set(Flavour::Upright, &NO_UPRIGHT),
            set(Flavour::Electric, &NO_ELECTRIC),
            set(Flavour::Harpsichord, &NO_HARPSICHORD),
        ],
        timing: None,
    }
}

/// A test set through the loader, from a folder that is removed at once.
fn build(flavour: Flavour, noisy: bool) -> Arc<SoundSet> {
    let dir = test_tmp::TestDir::new("piano-plugin-set");
    write(dir.path(), flavour, noisy);
    crate::loader::load(dir.path(), &crate::loader::KINDS).expect("the test set loads")
}

/// Four roots (MIDI 40, 52, 64, 76), two layers, stereo sines with a loop and no decay,
/// written into the existing folder `dir`.
pub(crate) fn write_set(dir: &Path) {
    write(dir, Flavour::Grand, false);
}

/// One noise file: a fading 700 Hz tone, 0.1 s.
fn noise_sample(dir: &Path, file: &str) -> NoiseSample {
    let frames = RATE as usize / 10;
    let audio: Vec<f32> = (0..frames)
        .map(|i| {
            let t = i as f32 / RATE as f32;
            0.5 * (1.0 - i as f32 / frames as f32) * (std::f32::consts::TAU * 700.0 * t).sin()
        })
        .collect();
    wav_writer::write_wav_f32(&dir.join(file), 1, RATE, &audio).expect("write a noise file");
    NoiseSample {
        file: file.into(),
        frames: frames as u64,
        gain: 1.0,
    }
}

/// The same for an electric piano: mono, so the engine pans it by key and runs the chain.
fn write(dir: &Path, flavour: Flavour, noisy: bool) {
    let kind = flavour.kind();
    let channels = if kind == SetKind::Electric { 1 } else { 2 };
    let pitch = match flavour {
        Flavour::Upright => 1.5,
        Flavour::Harpsichord => 2.0,
        _ => 1.0,
    };
    let mut roots = Vec::new();
    for r in 0..ROOTS {
        let midi = 40 + 12 * r as u8;
        let hz = pitch * 440.0 * 2f32.powf((f32::from(midi) - 69.0) / 12.0);
        let mut samples = Vec::new();
        for l in 0..LAYERS {
            let file = format!("r{r}l{l}.wav");
            let audio: Vec<f32> = (0..FRAMES * channels)
                .map(|i| {
                    let t = (i / channels) as f32 / RATE as f32;
                    0.25 * (std::f32::consts::TAU * hz * t + (i % channels) as f32).sin()
                })
                .collect();
            wav_writer::write_wav_f32(&dir.join(&file), channels as u16, RATE, &audio)
                .expect("write a file");
            samples.push(Sample::new(
                file,
                FRAMES as u64,
                1.5,
                Some(LoopPoints {
                    start: u64::from(RATE / 10),
                    end: FRAMES as u64,
                    seam_mismatch: 0.1,
                }),
                Some(Decay {
                    a: 1.0,
                    tau1_secs: 1e6,
                    tau2_secs: 1e6,
                    from_strike: false,
                }),
            ));
        }
        roots.push(Root {
            midi,
            cents: 0.0,
            settled: None,
            samples,
        });
    }
    let mut manifest = Manifest {
        version: VERSION,
        name: "synthetic".into(),
        kind,
        sample_rate: RATE,
        channels: channels as u16,
        codec: "wav".into(),
        pre_roll_frames: 0,
        layers: (0..LAYERS)
            .map(|i| Layer {
                source_layer: i as u32,
                level_db: -10.0,
                velocity_centre: 30 * (i as u8 + 1),
            })
            .collect(),
        roots,
        noises: noisy.then(|| Noises {
            sample_rate: RATE,
            release: vec![ReleaseNoise {
                midi: 52,
                sample: noise_sample(dir, "release.wav"),
            }],
            pedal_down: vec![noise_sample(dir, "down.wav")],
            pedal_up: vec![noise_sample(dir, "up.wav")],
        }),
    };
    write_balanced(dir, &mut manifest).expect("write the balanced manifest");
}
