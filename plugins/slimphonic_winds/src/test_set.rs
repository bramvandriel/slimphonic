//! The synthetic wind sets the plugin's tests play (a "trumpet" and a "sax" an octave up):
//! written once per test process, decoded into memory and their folders removed at once.

use crate::loader::{LoadFailure, SetResult};
use piano_core::balance::write_balanced;
use piano_core::manifest::{Layer, LoopPoints, Manifest, Root, Sample, SetKind, VERSION};
use piano_core::shared::load;
use piano_core::SoundSet;
use std::path::Path;
use std::sync::{Arc, OnceLock};

const RATE: u32 = 48_000;
const FRAMES: usize = RATE as usize;
/// The loop: whole periods of every root's tone (all are multiples of 100 Hz).
const LOOP: (u64, u64) = (RATE as u64 * 3 / 10, RATE as u64 * 9 / 10);
const SETTLED: u64 = RATE as u64 / 10;

/// The instrument that has no test set: its load fails, as a missing folder's does.
pub(crate) const NO_SET: usize = 3;

/// The test set of `instrument` (one shared decode per process; each a higher octave), or a
/// failure for `NO_SET`.
pub(crate) fn shared_set(instrument: usize) -> SetResult {
    static SETS: [OnceLock<Arc<SoundSet>>; NO_SET] = [const { OnceLock::new() }; NO_SET];
    let Some(cell) = SETS.get(instrument) else {
        return Err(LoadFailure {
            path: "no-test-set".into(),
            reason: "the test has no set for this instrument".into(),
            refused: None,
        });
    };
    Ok(cell
        .get_or_init(|| {
            let dir = test_tmp::TestDir::new("winds-plugin-set");
            write_set(dir.path(), instrument);
            load(dir.path(), &crate::loader::KINDS).expect("the test set loads")
        })
        .clone())
}

/// Three roots (MIDI 48, 60, 72), a soft and a loud take each: mono sines at multiples of
/// 100 Hz (`octave` doubles them), a shared loop and a settling frame.
pub(crate) fn write_set(dir: &Path, octave: usize) {
    let mut roots = Vec::new();
    for (r, midi) in [48u8, 60, 72].into_iter().enumerate() {
        let hz = 100.0 * (r + 1) as f32 * (1 + octave) as f32;
        let mut samples = Vec::new();
        for l in 0..2 {
            let file = format!("r{r}l{l}.wav");
            let audio: Vec<f32> = (0..FRAMES)
                .map(|i| 0.25 * (std::f32::consts::TAU * hz * i as f32 / RATE as f32).sin())
                .collect();
            wav_writer::write_wav_f32(&dir.join(&file), 1, RATE, &audio).expect("write a file");
            let looped = LoopPoints {
                start: LOOP.0,
                end: LOOP.1,
                seam_mismatch: 0.0,
            };
            // The soft take 16 dB under the loud one, as the layers' levels say.
            let gain = [0.24, 1.5][l];
            samples.push(Sample::new(file, FRAMES as u64, gain, Some(looped), None));
        }
        roots.push(Root {
            midi,
            cents: 0.0,
            settled: Some(SETTLED),
            samples,
        });
    }
    let mut manifest = Manifest {
        version: VERSION,
        name: "synthetic".into(),
        kind: SetKind::Wind,
        sample_rate: RATE,
        channels: 1,
        codec: "wav".into(),
        pre_roll_frames: 0,
        layers: (0..2)
            .map(|i| Layer {
                source_layer: i as u32,
                level_db: [-24.0, -8.0][i],
                velocity_centre: [40, 127][i],
            })
            .collect(),
        roots,
        noises: None,
    };
    write_balanced(dir, &mut manifest).expect("write the balanced manifest");
}
