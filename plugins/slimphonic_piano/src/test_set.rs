//! The synthetic sound set the plugin's tests play: written once per test process, decoded into
//! memory and its folder removed at once, so the parallel tests share one set and nothing is left
//! on disk.

use piano_core::balance::write_balanced;
use piano_core::manifest::{Decay, Layer, LoopPoints, Manifest, Root, Sample, VERSION};
use piano_core::SoundSet;
use std::cell::Cell;
use std::sync::{Arc, OnceLock};

const RATE: u32 = 48_000;
const FRAMES: usize = RATE as usize / 2;
const ROOTS: usize = 4;
const LAYERS: usize = 2;

thread_local! {
    /// Makes `loader::load_set` find nothing, for instances made on this thread.
    pub(crate) static NO_SET: Cell<bool> = const { Cell::new(false) };
}

/// The test set, or `None` while this thread asked for no set.
pub(crate) fn shared_set() -> Option<Arc<SoundSet>> {
    static SET: OnceLock<Arc<SoundSet>> = OnceLock::new();
    if NO_SET.with(Cell::get) {
        return None;
    }
    Some(SET.get_or_init(build).clone())
}

/// Four roots (MIDI 40, 52, 64, 76), two layers, stereo sines with a loop and no decay.
fn build() -> Arc<SoundSet> {
    let dir = test_tmp::TestDir::new("piano-plugin-set");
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
    write_balanced(dir.path(), &mut manifest).expect("write the balanced manifest");
    Arc::new(SoundSet::load(dir.path()).expect("the test set loads"))
}
