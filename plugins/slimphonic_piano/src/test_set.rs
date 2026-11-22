//! The synthetic sound set the plugin's tests play: written once per test process, decoded into
//! memory and its folder removed at once, so the parallel tests share one set and nothing is left
//! on disk.

use crate::loader::{LoadFailure, Sets};
use piano_core::balance::write_balanced;
use piano_core::manifest::{Decay, Layer, LoopPoints, Manifest, Root, Sample, VERSION};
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
}

/// The test set as both sets (one shared decode per process), or failures while this thread
/// asked for no set.
pub(crate) fn shared_sets() -> Sets {
    static SET: OnceLock<Arc<SoundSet>> = OnceLock::new();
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
    let set = SET.get_or_init(build);
    Sets {
        grand: Ok(set.clone()),
        electric: Ok(set.clone()),
        timing: None,
    }
}

/// The test set through the loader, from a folder that is removed at once.
fn build() -> Arc<SoundSet> {
    let dir = test_tmp::TestDir::new("piano-plugin-set");
    write_set(dir.path());
    crate::loader::load(dir.path()).expect("the test set loads")
}

/// Four roots (MIDI 40, 52, 64, 76), two layers, stereo sines with a loop and no decay,
/// written into the existing folder `dir`.
pub(crate) fn write_set(dir: &Path) {
    let mut roots = Vec::new();
    for r in 0..ROOTS {
        let midi = 40 + 12 * r as u8;
        let hz = 440.0 * 2f32.powf((f32::from(midi) - 69.0) / 12.0);
        let mut samples = Vec::new();
        for l in 0..LAYERS {
            let file = format!("r{r}l{l}.wav");
            let audio: Vec<f32> = (0..FRAMES * 2)
                .map(|i| {
                    let t = (i / 2) as f32 / RATE as f32;
                    0.25 * (std::f32::consts::TAU * hz * t + (i % 2) as f32).sin()
                })
                .collect();
            wav_writer::write_wav_f32(&dir.join(&file), 2, RATE, &audio).expect("write a file");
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
        sample_rate: RATE,
        channels: 2,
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
        noises: None,
    };
    write_balanced(dir, &mut manifest).expect("write the balanced manifest");
}
