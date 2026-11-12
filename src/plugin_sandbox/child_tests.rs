//! The child's job loop on its own, in this process: a job against a hosted effect that only
//! records what it is handed.

use super::{run_job, Hosted, Scratch, SharedControls};
use crate::atomic_value::AtomicF32;
use crate::effects::{Effect, EffectControl, MAX_BLOCK_FRAMES};
use crate::lock::AudioMutex;
use crate::note_log::{TapEvent, TapKind};
use crate::platform::shm::SharedMemory;
use crate::plugin_sandbox::wire::{Replay, Wire, WireParam, CHANNELS, JOB_NOTES, PARAM_VALUE};
use crate::plugin_sleep::HeldNotes;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// An effect that keeps the notes it is handed.
struct Recorder(Arc<Mutex<Vec<TapEvent>>>);

impl Effect for Recorder {
    fn process(&mut self, _buffer: &mut [f32], _channels: usize, _sample_rate: u32) {}

    fn set_notes(&mut self, notes: &[TapEvent]) {
        self.0.lock().unwrap().extend_from_slice(notes);
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

#[test]
fn a_job_that_finds_the_plugin_locked_waits_for_it_and_delivers_its_values_and_notes() {
    let wire = Wire::new(SharedMemory::create(Wire::BYTES).unwrap()).unwrap();
    let control = EffectControl::new(
        "Gain".to_string(),
        Arc::new(AtomicF32::new(0.0)),
        0.0,
        1.0,
        0.0,
    );
    let seen = Arc::new(Mutex::new(Vec::new()));
    let audio_half = AudioMutex::new(Some(Hosted {
        effect: Box::new(Recorder(seen.clone())),
        sample_rate: 48_000,
        max_frames: MAX_BLOCK_FRAMES,
        controls: Arc::new(SharedControls::new(vec![control.clone()])),
        held: HeldNotes::default(),
    }));
    let note = TapEvent {
        kind: TapKind::NoteOn,
        key: 60,
        channel: 0,
        note_id: -1,
        a: 0.8,
        b: 0.0,
        offset_frames: 3,
    };
    let replay = Replay {
        flags: JOB_NOTES,
        notes: &[note],
        params: &[WireParam {
            kind: PARAM_VALUE,
            index: 0,
            value: 0.7,
        }],
        ..Default::default()
    };
    wire.post(0, &[0.5; 64 * CHANNELS], 0, &replay)
        .expect("room for the job");
    let job = wire.next_job().expect("the posted job");
    // A render-mode switch taking the plugin over holds its lock for a moment.
    let switch = audio_half.lock_for_test();
    std::thread::scope(|scope| {
        let job_loop = scope.spawn(|| {
            let mut scratch = Scratch::new();
            crate::lock::as_audio_thread(|| run_job(&wire, &audio_half, &job, &mut scratch));
        });
        std::thread::sleep(Duration::from_millis(20));
        assert!(!job_loop.is_finished(), "the job waits for the plugin");
        drop(switch);
    });
    assert_eq!(
        control.value.get(),
        0.7,
        "the job's value reached the control"
    );
    assert_eq!(
        *seen.lock().unwrap(),
        [note],
        "the job's note reached the plugin"
    );
}
