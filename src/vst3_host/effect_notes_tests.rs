//! Notes into a VST3 effect with an event input (`Vst3Effect::set_notes`),
//! against the fake plugin: the event list it is handed, a note waking a
//! sleeping plugin, and no events for an effect without the bus. And back out
//! of one loaded as a MIDI effect (`Effect::take_notes`, `NoteOutListObj`):
//! what is collected, what is not, a MIDI effect with no audio output, and a
//! restart.

use super::fake_plugin::{load, FakeState};
use super::lifecycle_tests::{config, fake_effect};
use super::*;
use crate::effects::Effect;
use crate::note_log::{NoteList, TapEvent, TapKind, NOTE_OUT_CAPACITY};
use std::sync::atomic::Ordering;
use std::sync::Arc;

const BLOCK: usize = 64;
const RATE: u32 = 48_000;
const QUIET_BLOCKS: usize = 750;

fn fx(event_in: bool) -> (Arc<FakeState>, Vst3Effect, Box<Vst3Gui>) {
    let state = FakeState::new(config(true));
    if event_in {
        state.layout.lock().unwrap().event_in = 1;
    }
    state.record_midi.store(true, Ordering::SeqCst);
    let (effect, gui) = fake_effect(&state);
    (state, effect, gui)
}

fn tap(kind: TapKind, key: u8, a: f32, offset_frames: u32) -> TapEvent {
    TapEvent {
        kind,
        key,
        channel: 0,
        note_id: -1,
        a,
        b: 0.0,
        offset_frames,
        flags: 0,
    }
}

fn block(effect: &mut Vst3Effect, notes: &[TapEvent]) {
    let mut buffer = vec![0.0f32; BLOCK * 2];
    crate::lock::as_audio_thread(|| {
        effect.set_notes(notes);
        effect.process(&mut buffer, 2, RATE);
    });
}

fn last_events(state: &FakeState) -> Vec<(i32, bool, i16)> {
    state
        .blocks_seen
        .lock()
        .unwrap()
        .last()
        .map(|b| {
            b.events
                .iter()
                .map(|e| (e.offset, e.is_on, e.pitch))
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn an_effect_with_an_event_input_receives_the_notes_at_their_offsets() {
    let (state, mut effect, _gui) = fx(true);
    assert!(effect.has_event_in());
    block(
        &mut effect,
        &[
            tap(TapKind::NoteOn, 60, 100.0, 10),
            tap(TapKind::NoteOff, 60, 0.0, 40),
            tap(TapKind::ControlChange, 7, 99.0, 41),
        ],
    );
    assert_eq!(last_events(&state), [(10, true, 60), (40, false, 60)]);
    block(&mut effect, &[]);
    assert!(last_events(&state).is_empty(), "handed over once");
}

#[test]
fn an_effect_without_an_event_input_hears_no_notes() {
    let (state, mut effect, _gui) = fx(false);
    assert!(!effect.has_event_in());
    block(&mut effect, &[tap(TapKind::NoteOn, 60, 100.0, 10)]);
    assert!(last_events(&state).is_empty());
}

#[test]
fn a_sleeping_effect_wakes_on_a_note() {
    let (state, mut effect, _gui) = fx(true);
    state.quiet.store(true, Ordering::SeqCst);
    for _ in 0..QUIET_BLOCKS + 5 {
        block(&mut effect, &[]);
    }
    assert!(effect.is_asleep_for_test(), "it slept");
    state.quiet.store(false, Ordering::SeqCst);
    let before = state.count("processor.process");
    block(&mut effect, &[tap(TapKind::NoteOn, 64, 90.0, 7)]);
    assert!(
        state.count("processor.process") > before,
        "woken and processed"
    );
    assert_eq!(last_events(&state), [(7, true, 64)]);
}

/// A fake with an event input and `event_out` event outputs that echoes every
/// note it gets; `audio_out: false` declares no audio output.
fn echoing(event_out: i32, audio_out: bool) -> Arc<FakeState> {
    let state = FakeState::new(config(true));
    {
        let mut layout = state.layout.lock().unwrap();
        layout.event_in = 1;
        layout.event_out = event_out;
        if !audio_out {
            layout.audio_out.clear();
        }
    }
    state.echo_times.store(1, Ordering::SeqCst);
    state
}

/// An audio half around the fake loaded as `kind`, the GUI half beside it.
fn loaded_as(state: &Arc<FakeState>, kind: BusKind) -> Result<(Vst3Effect, Box<Vst3Gui>), String> {
    let loaded = load(state, None, kind)?;
    let parts = unsafe { loaded.finish(48_000, 256) };
    let effect = Vst3Effect::assemble(parts.core, None, 48_000, 256, parts.param_ids, parts.params);
    Ok((effect, parts.gui))
}

fn taken(effect: &mut dyn Effect) -> Vec<(TapKind, u8, f32, u32)> {
    let mut out = NoteList::preallocated();
    effect.take_notes(&mut out);
    out.events()
        .iter()
        .map(|e| (e.kind, e.key, e.a, e.offset_frames))
        .collect()
}

#[test]
fn a_midi_effect_with_an_event_output_hands_back_the_notes_it_was_given_at_their_offsets() {
    let state = echoing(1, true);
    let (mut effect, _gui) = loaded_as(&state, BusKind::MidiEffect).expect("loads");
    assert!(effect.has_note_output());
    assert!(state
        .calls()
        .contains(&"component.activateBus(event-out,1)".to_string()));
    block(
        &mut effect,
        &[
            tap(TapKind::NoteOn, 60, 100.0, 10),
            tap(TapKind::NoteOff, 60, 0.0, 40),
            tap(TapKind::ControlChange, 7, 99.0, 41),
        ],
    );
    assert_eq!(
        taken(&mut effect),
        [
            (TapKind::NoteOn, 60, 100.0, 10),
            (TapKind::NoteOff, 60, 0.0, 40)
        ]
    );
}

#[test]
fn a_second_take_notes_gives_nothing() {
    let state = echoing(1, true);
    let (mut effect, _gui) = loaded_as(&state, BusKind::MidiEffect).expect("loads");
    block(&mut effect, &[tap(TapKind::NoteOn, 62, 90.0, 3)]);
    assert_eq!(taken(&mut effect).len(), 1);
    assert!(taken(&mut effect).is_empty(), "taken once");
    block(&mut effect, &[tap(TapKind::NoteOn, 64, 90.0, 3)]);
    block(&mut effect, &[]);
    assert!(
        taken(&mut effect).is_empty(),
        "only the last block's notes are handed back"
    );
}

#[test]
fn a_plugin_loaded_as_an_ordinary_effect_has_its_event_output_left_off_and_hands_back_nothing() {
    let state = echoing(1, true);
    state.record_midi.store(true, Ordering::SeqCst);
    let (mut effect, _gui) = loaded_as(&state, BusKind::Audio).expect("loads");
    assert!(!effect.has_note_output());
    assert!(state
        .calls()
        .contains(&"component.activateBus(event-out,0)".to_string()));
    block(&mut effect, &[tap(TapKind::NoteOn, 60, 100.0, 10)]);
    assert_eq!(last_events(&state), [(10, true, 60)], "it got the note");
    assert!(taken(&mut effect).is_empty());
}

#[test]
fn a_midi_effect_without_an_audio_output_loads_and_leaves_the_audio_buffer_untouched() {
    let state = echoing(1, false);
    let (mut effect, _gui) = loaded_as(&state, BusKind::MidiEffect).expect("loads");
    let mut buffer = vec![0.25f32; BLOCK * 2];
    crate::lock::as_audio_thread(|| {
        effect.set_notes(&[tap(TapKind::NoteOn, 67, 80.0, 5)]);
        effect.process(&mut buffer, 2, RATE);
    });
    assert!(buffer.iter().all(|&s| s == 0.25), "untouched");
    assert_eq!(taken(&mut effect), [(TapKind::NoteOn, 67, 80.0, 5)]);
}

#[test]
fn an_ordinary_effect_without_an_audio_output_is_still_refused() {
    let state = echoing(1, false);
    assert!(loaded_as(&state, BusKind::Audio).is_err());
    assert!(
        load(&state, None, BusKind::Event).is_err(),
        "nor an instrument"
    );
}

#[test]
fn more_notes_than_the_list_holds_are_dropped_and_counted_without_allocating() {
    let state = echoing(1, true);
    let (mut effect, _gui) = loaded_as(&state, BusKind::MidiEffect).expect("loads");
    let notes: Vec<TapEvent> = (0..8)
        .map(|i| tap(TapKind::NoteOn, 60 + i, 100.0, i as u32))
        .collect();
    let sent = NOTE_OUT_CAPACITY + 352;
    state.echo_times.store(sent / notes.len(), Ordering::SeqCst);
    state.quiet.store(true, Ordering::SeqCst);
    block(&mut effect, &notes);
    let mut out = NoteList::preallocated();
    effect.take_notes(&mut out);
    out.clear();
    out.take_dropped();
    let mut buffer = vec![0.0f32; BLOCK * 2];
    let (allocs, frees) = crate::lock::as_audio_thread(|| {
        let (a, f) = (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        );
        effect.set_notes(&notes);
        effect.process(&mut buffer, 2, RATE);
        effect.take_notes(&mut out);
        (
            alloc_counter::thread_alloc_count() - a,
            alloc_counter::thread_free_count() - f,
        )
    });
    assert_eq!((allocs, frees), (0, 0));
    assert_eq!(out.events().len(), NOTE_OUT_CAPACITY);
    assert_eq!(out.take_dropped(), (sent - NOTE_OUT_CAPACITY) as u32);
}

#[test]
fn the_notes_survive_a_restart_of_the_plugin() {
    use super::restart::tests::serve;
    use crate::effects::EffectSlot;
    let state = echoing(1, true);
    let loaded = load(&state, None, BusKind::MidiEffect).expect("loads");
    let parts = unsafe { loaded.finish(48_000, 256) };
    let effect = Vst3Effect::assemble(
        parts.core,
        Some(parts.gui),
        48_000,
        256,
        parts.param_ids,
        parts.params,
    );
    let slot = EffectSlot::new(
        "Fake VST3 MIDI effect".to_string(),
        crate::plugin_source::PluginSource::Vst3 {
            so_path: "/nowhere/fake.vst3".into(),
            class_id: super::fake_plugin::COMPONENT_CID,
        },
        parts.controls,
        Box::new(effect),
        None,
    );
    let mark = state.calls().len();
    state.request_restart(RESTART_IO_CHANGED);
    assert!(serve(&slot).is_some());
    assert!(
        state.calls()[mark..].contains(&"component.activateBus(event-out,1)".to_string()),
        "the renegotiation switches the event output on again"
    );
    let mut buffer = vec![0.0f32; BLOCK * 2];
    let notes = crate::lock::as_audio_thread(|| {
        let mut effect = slot.processor.try_lock_audio().expect("free");
        effect.set_notes(&[tap(TapKind::NoteOn, 72, 64.0, 20)]);
        effect.process(&mut buffer, 2, RATE);
        taken(&mut **effect)
    });
    assert_eq!(notes, [(TapKind::NoteOn, 72, 64.0, 20)]);
}

/// For the managing session, on a real plugin (LibreArp): every class of the
/// `.vst3` bundle (or `.so`) in `SLIMPHONIC_VST3_LAYOUT`, its buses as this
/// host negotiates them, and whether it loads as a MIDI effect and as an
/// audio effect. Loads in this process and opens no window.
#[test]
#[ignore]
fn prints_the_bus_layout_of_the_vst3_named_by_the_environment() {
    let Some(path) = std::env::var_os("SLIMPHONIC_VST3_LAYOUT") else {
        println!("[layout] skipped: set SLIMPHONIC_VST3_LAYOUT to a .vst3 bundle or .so");
        return;
    };
    let path = std::path::PathBuf::from(path);
    let binaries = if path.is_dir() {
        crate::plugin_library::vst3_bundle_binaries(&path)
    } else {
        vec![path.clone()]
    };
    assert!(!binaries.is_empty(), "no binary in {}", path.display());
    for so in binaries {
        let classes = plugins_in_file(&so).expect("the module opens");
        println!("[layout] {}: {} class(es)", so.display(), classes.len());
        for info in &classes {
            println!(
                "[layout] class {:?} (sub-categories {:?}, scanned as instrument: {})",
                info.name, info.sub_categories, info.is_instrument
            );
            for role in [
                crate::effects::EffectRole::Midi,
                crate::effects::EffectRole::Audio,
            ] {
                match instantiate_as(info, 48_000, 512, None, role) {
                    Ok((mut effect, _controls)) => {
                        let effect = effect
                            .as_any_mut()
                            .downcast_mut::<Vst3Effect>()
                            .expect("a Vst3Effect");
                        let plan = effect.core.plan();
                        println!(
                            "[layout]   as {role:?} effect: loads; audio in {:?} (main {}, \
                             sidechain {}), audio out {:?} (main {}), event in {} (on: {}), \
                             event out {} (on: {})",
                            plan.inputs,
                            plan.main_in,
                            plan.sidechain,
                            plan.outputs,
                            plan.main_out,
                            plan.event_in,
                            plan.event_in_on,
                            plan.event_out,
                            plan.event_out_on,
                        );
                    }
                    Err(message) => println!("[layout]   as {role:?} effect: refused: {message}"),
                }
            }
        }
    }
}
