//! The synthetic sound set the plugin's tests play: written once per test process, decoded into
//! memory and its folder removed at once, so the parallel tests share one set and nothing is left
//! on disk.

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

    /// Gives both sets the same mechanical noises, for instances made on this thread.
    pub(crate) static NOISES: Cell<bool> = const { Cell::new(false) };

    /// Makes only the grand set missing, for instances made on this thread.
    pub(crate) static NO_GRAND: Cell<bool> = const { Cell::new(false) };

    /// Makes only the electric set missing, for instances made on this thread.
    pub(crate) static NO_ELECTRIC: Cell<bool> = const { Cell::new(false) };
}

/// The test sets (one shared decode per process): a stereo grand and a mono electric piano,
/// or failures while this thread asked for none.
pub(crate) fn shared_sets() -> Sets {
    static SETS: [OnceLock<Arc<SoundSet>>; 4] = [const { OnceLock::new() }; 4];
    let failure = || LoadFailure {
        path: "no-sounds".into(),
        reason: "the test asked for no set".into(),
    };
    if NO_SET.with(Cell::get) {
        return Sets {
            grand: Err(failure()),
            electric: Err(failure()),
            timing: None,
        };
    }
    if let Some(sounds) = REAL_SOUNDS.with_borrow(Clone::clone) {
        return crate::loader::load_sets_in(&sounds);
    }
    let noisy = NOISES.with(Cell::get);
    let slot = |kind: SetKind| {
        let i = 2 * usize::from(noisy) + usize::from(kind == SetKind::Electric);
        Ok(SETS[i].get_or_init(|| build(kind, noisy)).clone())
    };
    let grand = if NO_GRAND.with(Cell::get) {
        Err(failure())
    } else {
        slot(SetKind::Grand)
    };
    let electric = if NO_ELECTRIC.with(Cell::get) {
        Err(failure())
    } else {
        slot(SetKind::Electric)
    };
    Sets {
        grand,
        electric,
        timing: None,
    }
}

/// A test set through the loader, from a folder that is removed at once.
fn build(kind: SetKind, noisy: bool) -> Arc<SoundSet> {
    let dir = test_tmp::TestDir::new("piano-plugin-set");
    write(dir.path(), kind, noisy);
    crate::loader::load(dir.path()).expect("the test set loads")
}

/// Four roots (MIDI 40, 52, 64, 76), two layers, stereo sines with a loop and no decay,
/// written into the existing folder `dir`.
pub(crate) fn write_set(dir: &Path) {
    write(dir, SetKind::Grand, false);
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
fn write(dir: &Path, kind: SetKind, noisy: bool) {
    let channels = if kind == SetKind::Electric { 1 } else { 2 };
    let mut roots = Vec::new();
    for r in 0..ROOTS {
        let midi = 40 + 12 * r as u8;
        let hz = 440.0 * 2f32.powf((f32::from(midi) - 69.0) / 12.0);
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
