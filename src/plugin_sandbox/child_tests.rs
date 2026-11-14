//! The child's job loop on its own, in this process: a job against a hosted effect that only
//! records what it is handed, and a hosted instrument whose notes come back to a proxy on the
//! same block.

use super::{notes_to_app, run_job, serve, Hosted, Plugin, Scratch, SharedControls};
use crate::atomic_value::AtomicF32;
use crate::effects::{Effect, EffectControl, MAX_BLOCK_FRAMES};
use crate::instrument::Instrument;
use crate::lock::AudioMutex;
use crate::note_log::{TapEvent, TapKind};
use crate::platform::shm::SharedMemory;
use crate::plugin_sandbox::proxy::{ParamLink, Pipeline, SandboxedInstrument, Shared};
use crate::plugin_sandbox::wire::{
    Replay, Wire, WireEvent, WireParam, CHANNELS, EDIT_VALUE, JOB_NOTES, PARAM_VALUE,
};
use crate::plugin_sleep::HeldNotes;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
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
        plugin: Plugin::Effect(Box::new(Recorder(seen.clone()))),
        sample_rate: 48_000,
        max_frames: MAX_BLOCK_FRAMES,
        controls: Arc::new(SharedControls::new(vec![control.clone()])),
        held: HeldNotes::default(),
        note_frame: Arc::new(AtomicU64::new(0)),
        readouts: Default::default(),
    }));
    let note = TapEvent {
        kind: TapKind::NoteOn,
        key: 60,
        channel: 0,
        note_id: -1,
        a: 0.8,
        b: 0.0,
        offset_frames: 3,
        flags: 0,
    };
    let replay = Replay {
        flags: JOB_NOTES,
        notes: &[WireEvent::of(&note, false)],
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

/// The fake CLAP instrument, sending each note it is handed back out on the same frame, hosted
/// as a child hosts it, behind a sandboxed instrument on the same block: each note comes back to
/// the proxy with the call that plays its frame, `D` frames after the call that sent it in, at
/// the same offset.
#[test]
fn a_note_the_plugin_sends_reaches_the_proxy_on_its_own_frame_one_pipeline_delay_late() {
    const DELAY: u32 = 256;
    const CALL: usize = 64;
    let wire = Arc::new(Wire::new(SharedMemory::create(Wire::BYTES).unwrap()).unwrap());
    let state = Arc::new(crate::clap_host::fake_plugin::FakeState::default());
    state.echo_notes.store(true, Ordering::Relaxed);
    let (mut instrument, controls) =
        crate::clap_host::fake_plugin::fake_instrument(state, "Echo", MAX_BLOCK_FRAMES);
    let (_main_thread, facts) = crate::plugin_source::detach_instrument(&mut instrument);
    let audio_half = AudioMutex::new(Some(Hosted {
        plugin: Plugin::Instrument(instrument),
        sample_rate: 48_000,
        max_frames: MAX_BLOCK_FRAMES,
        controls: Arc::new(SharedControls::new(controls.clone())),
        held: HeldNotes::default(),
        note_frame: notes_to_app(&wire, &facts.readouts),
        readouts: facts.readouts.clone(),
    }));
    let shared = Arc::new(Shared {
        delay: AtomicU32::new(DELAY),
        ..Default::default()
    });
    let params = ParamLink::new(&controls);
    let pipeline = Pipeline::new(wire.clone(), shared, "Echo", params, &controls);
    let mut sandboxed = SandboxedInstrument::new(pipeline, Vec::new());
    let mut scratch = Scratch::new();
    let mut back = Vec::new();
    let mut output = vec![0.0; CALL * CHANNELS];
    crate::lock::as_audio_thread(|| {
        for call in 0..12 {
            match call {
                0 => sandboxed.note_on_at(60, 100, 0, 5, false),
                1 => sandboxed.note_off_at(60, 0, 0, 30, false),
                _ => {}
            }
            let transport = crate::instrument::TransportInfo::default();
            sandboxed.render(&mut output, CHANNELS, 48_000, 1.0, 1.0, &transport);
            sandboxed.pipeline.take_output_events(|event| {
                back.push((event.kind, call * CALL + event.offset_frames as usize))
            });
            // The child's turn: every job posted so far, as its loop would run them.
            while let Some(job) = wire.next_job() {
                run_job(&wire, &audio_half, &job, &mut scratch);
                wire.finish(&job);
            }
        }
    });
    let delay = DELAY as usize;
    assert_eq!(
        back,
        [
            (TapKind::NoteOn, delay + 5),
            (TapKind::NoteOff, delay + CALL + 30)
        ]
    );
}

/// The track's name and colour, as the app tells them, reach the hosted plugin's own half
/// (`clap.track-info`), and the request is not answered.
#[test]
fn a_track_info_request_tells_the_hosted_plugin_and_has_no_reply() {
    use crate::plugin_gui::{PluginTrackInfo, TrackRole};
    use crate::plugin_sandbox::link::{Load, PluginKind, Request, TrackInfo};
    let wire = Arc::new(Wire::new(SharedMemory::create(Wire::BYTES).unwrap()).unwrap());
    let audio_half = AudioMutex::new(None);
    let mut kept = None;
    let load = Load {
        kind: PluginKind::Effect,
        role: crate::effects::EffectRole::Audio,
        source: crate::plugin_sandbox::proxy_tests::saturation(),
        display_name: "Saturation".to_string(),
        sample_rate: 48_000,
        max_frames: MAX_BLOCK_FRAMES as u32,
        channels: CHANNELS as u32,
        state: None,
    };
    let loaded = serve(Request::Instantiate(load), &wire, &audio_half, &mut kept);
    assert!(loaded.is_some(), "a load is answered");
    let info = PluginTrackInfo {
        name: "Lead",
        color: Some(eframe::egui::Color32::from_rgb(200, 100, 50)),
        role: TrackRole::Bus,
    };
    let request = Request::TrackInfo(TrackInfo::of(&info));
    assert!(serve(request, &wire, &audio_half, &mut kept).is_none());
    let told = kept
        .as_mut()
        .and_then(|kept| kept.native_gui.as_mut())
        .and_then(|gui| gui.as_clap_main_mut())
        .and_then(|main| main.track_info_for_test())
        .expect("the plugin was told");
    assert!(told.matches(&info));
}

/// A Drum Kit loaded with a state that names a pad answers its load with those names; renaming
/// another pad makes the plugin say its names changed (`clap.note-name`'s `changed`), and the
/// child has the new list for the app once.
#[test]
fn a_plugin_s_note_names_go_with_its_load_and_again_once_after_it_says_they_changed() {
    use crate::plugin_sandbox::link::{Load, PluginKind, Reply, Request};
    let kit = crate::plugin_sandbox::proxy_tests::bundled(
        "slimphonic_drumkit",
        "drumkit.clap",
        crate::BUNDLED_DRUMKIT_ID,
    );
    let named = {
        let mut loaded = kit
            .instantiate_instrument("Drum Kit", 48_000, None, None)
            .unwrap();
        let gui = loaded.native_gui.as_deref_mut().unwrap();
        assert!(gui.as_clap_main_mut().unwrap().set_drum_pad_name(0, "Kick"));
        gui.save_state().unwrap()
    };
    let wire = Arc::new(Wire::new(SharedMemory::create(Wire::BYTES).unwrap()).unwrap());
    let audio_half = AudioMutex::new(None);
    let mut kept = None;
    let load = Load {
        kind: PluginKind::Instrument,
        role: crate::effects::EffectRole::Audio,
        source: kit,
        display_name: "Drum Kit".to_string(),
        sample_rate: 48_000,
        max_frames: MAX_BLOCK_FRAMES as u32,
        channels: CHANNELS as u32,
        state: Some(named.encode()),
    };
    let Some(Reply::Instantiated(Ok(loaded))) =
        serve(Request::Instantiate(load), &wire, &audio_half, &mut kept)
    else {
        panic!("a load is answered");
    };
    let names = |list: &[crate::clap_host::ClapNoteNameEntry]| -> Vec<String> {
        list.iter().map(|n| n.name.clone()).collect()
    };
    assert_eq!(names(&loaded.note_names), ["Kick"]);
    let kept = kept.as_mut().unwrap();
    assert!(kept.changed_note_names().is_none(), "sent with the load");
    let main = kept
        .native_gui
        .as_mut()
        .unwrap()
        .as_clap_main_mut()
        .unwrap();
    assert!(main.set_drum_pad_name(1, "Snare"));
    let changed = kept.changed_note_names().expect("the new list");
    assert_eq!(names(&changed), ["Kick", "Snare"]);
    assert!(kept.changed_note_names().is_none(), "once");
}

/// The probe's Self Edit makes it move Plain from its own side, here twice between two ticks of
/// the child's main thread. The tick reports the value Plain ends on; edits that end where Plain
/// began (0.5, what the app holds) report nothing, as the app's own poll of an in-process plugin
/// adopts nothing then.
#[test]
fn a_tick_reports_the_value_the_plugin_s_edits_end_on_and_nothing_when_they_end_where_they_began() {
    use crate::plugin_sandbox::link::{Load, PluginKind, Request};
    let wire = Arc::new(Wire::new(SharedMemory::create(Wire::BYTES).unwrap()).unwrap());
    let audio_half = AudioMutex::new(None);
    let mut kept = None;
    let load = Load {
        kind: PluginKind::Effect,
        role: crate::effects::EffectRole::Audio,
        source: crate::plugin_sandbox::param_tests::probe(),
        display_name: "Probe".to_string(),
        sample_rate: 48_000,
        max_frames: MAX_BLOCK_FRAMES as u32,
        channels: CHANNELS as u32,
        state: None,
    };
    assert!(serve(Request::Instantiate(load), &wire, &audio_half, &mut kept).is_some());
    let kept = kept.as_mut().expect("the probe loaded");
    let index = |name| {
        let controls = &kept.controls.controls;
        controls.iter().position(|c| c.has_name(name)).unwrap() as u32
    };
    let (self_edit, plain) = (index("Self Edit"), index("Plain"));
    let mut scratch = Scratch::new();
    let mut start = 0;
    let mut edits_after = |values: &[f32], kept: &mut super::Kept| {
        for &value in values {
            let params = [WireParam {
                kind: PARAM_VALUE,
                index: self_edit,
                value,
            }];
            let replay = Replay {
                params: &params,
                ..Default::default()
            };
            wire.post(start, &[0.25; 64 * CHANNELS], 0, &replay)
                .expect("room for the job");
            start += 64;
            let job = wire.next_job().expect("the posted job");
            crate::lock::as_audio_thread(|| run_job(&wire, &audio_half, &job, &mut scratch));
            wire.finish(&job);
        }
        kept.tick(&wire, &audio_half);
        std::iter::from_fn(|| wire.take_edit())
            .map(|edit| (edit.kind, edit.index, edit.value))
            .collect::<Vec<_>>()
    };
    assert_eq!(edits_after(&[0.3, 0.5], kept), [], "back where it began");
    assert_eq!(
        edits_after(&[0.3, 0.4], kept),
        [(EDIT_VALUE, plain, 0.4)],
        "the value it ended on"
    );
}
