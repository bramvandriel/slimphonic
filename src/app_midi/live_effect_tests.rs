//! Live play into an open audio effect while the transport is stopped (`live_effect_target`):
//! where the pool's focus lane goes, and which notes end when it moves. The fake CLAP effect
//! stands in for Zuiver: it has a note input and takes no cable.

use super::*;
use crate::clap_host::fake_plugin::{fake_effect, FakeState};
use crate::effects::EffectSlot;
use crate::live_events::LiveEvent::{self, NoteOff, NoteOn};
use crate::lock::LockIgnorePoison;
use crate::plugin_source::PluginSource;
use crate::ui::window_placement::EditorWindow;
use clap_abi::{CLAP_AUDIO_PORT_IS_MAIN, CLAP_NOTE_DIALECT_CLAP};
use std::sync::atomic::Ordering;

const KEYS: u16 = 2;
const KEYS_PORT: &str = "Keys:Keys MIDI 1 21:0";
const KEY: u8 = 60;
const STEREO_MAIN: (u32, u32) = (2, CLAP_AUDIO_PORT_IS_MAIN);

fn app() -> SlimphonicApp {
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    app.midi.plug_for_test(&[KEYS_PORT]);
    app
}

fn effect_slot(with_note_input: bool) -> Arc<EffectSlot> {
    let state = Arc::new(FakeState::default());
    {
        let mut answers = state.answers.lock_ignore_poison();
        answers.push(c"clap.audio-ports");
        if with_note_input {
            answers.push(c"clap.note-ports");
        }
    }
    state
        .note_dialects
        .store(CLAP_NOTE_DIALECT_CLAP, Ordering::Relaxed);
    *state.ports_in.lock_ignore_poison() = vec![STEREO_MAIN];
    *state.ports_out.lock_ignore_poison() = vec![STEREO_MAIN];
    let (processor, controls) = fake_effect(state, "Fake");
    EffectSlot::new(
        "Fake".to_string(),
        PluginSource::Clap {
            path: "/nowhere/fake.clap".into(),
            plugin_id: "com.slimphonic.fake".to_string(),
        },
        controls,
        processor,
        None,
    )
}

/// An instrument track in focus and a Bus holding `slot` on its audio chain.
fn rig(app: &mut SlimphonicApp, slot: &Arc<EffectSlot>) -> usize {
    let focus = app.add_empty_instrument_track();
    let bus = app.add_track(crate::InstrumentKind::Bus);
    app.tracks[bus]
        .track
        .effects
        .edit(|chain| chain.push(slot.clone()));
    app.selection = crate::Selection::single(app.tracks[focus].id);
    sync(app);
    focus
}

fn sync(app: &SlimphonicApp) {
    app.midi.set_routes(app.live_routes());
}

fn open(app: &mut SlimphonicApp, slot: &EffectSlot) {
    app.open_editor(EditorWindow::Effect(slot.id));
    sync(app);
}

fn instrument_events(app: &SlimphonicApp, idx: usize) -> Vec<LiveEvent> {
    std::iter::from_fn(|| app.tracks[idx].track.pop_live_event()).collect()
}

fn slot_events(slot: &EffectSlot) -> Vec<LiveEvent> {
    let queue = slot.live_queue();
    std::iter::from_fn(|| queue.pop()).collect()
}

fn key_down(app: &SlimphonicApp) {
    app.midi.receive_from_for_test(KEYS, &[0x90, KEY, 100]);
}

fn on() -> LiveEvent {
    NoteOn {
        note: KEY,
        velocity: 100,
        channel: 0,
    }
}

fn off() -> LiveEvent {
    NoteOff {
        note: KEY,
        channel: 0,
    }
}

#[test]
fn live_keys_reach_an_open_effect_with_no_cable() {
    crate::settings::with_temp_config_home(|| {
        let slot = effect_slot(true);
        let mut app = app();
        let focus = rig(&mut app, &slot);
        assert_eq!(slot.midi_source(), None, "no cable");
        open(&mut app, &slot);
        key_down(&app);
        app.midi.keyboard().note_on(KEY + 2, 100);
        assert_eq!(
            slot_events(&slot).len(),
            2,
            "the MIDI device and the keyboard"
        );
        assert!(
            instrument_events(&app, focus).is_empty(),
            "the focus track hears nothing"
        );
    });
}

#[test]
fn opening_the_window_ends_the_instruments_held_notes() {
    crate::settings::with_temp_config_home(|| {
        let slot = effect_slot(true);
        let mut app = app();
        let focus = rig(&mut app, &slot);
        key_down(&app);
        assert_eq!(instrument_events(&app, focus), vec![on()]);
        open(&mut app, &slot);
        assert_eq!(instrument_events(&app, focus), vec![off()], "no hung note");
        assert!(slot_events(&slot).is_empty(), "the slot got nothing yet");
    });
}

#[test]
fn play_returns_live_keys_to_the_focus_track() {
    crate::settings::with_temp_config_home(|| {
        let slot = effect_slot(true);
        let mut app = app();
        let focus = rig(&mut app, &slot);
        open(&mut app, &slot);
        key_down(&app);
        assert_eq!(slot_events(&slot), vec![on()]);
        // The transport starts: the override ends, the slot's note ends, the track hears keys.
        app.playing = true;
        sync(&app);
        assert_eq!(slot_events(&slot), vec![off()], "no hung note on the slot");
        key_down(&app);
        assert_eq!(instrument_events(&app, focus), vec![on()]);
        assert!(slot_events(&slot).is_empty());
        // Stopped again with the window still open: back to the effect.
        app.playing = false;
        sync(&app);
        assert_eq!(
            instrument_events(&app, focus),
            vec![off()],
            "no hung note on the track"
        );
        key_down(&app);
        assert_eq!(slot_events(&slot), vec![on()]);
    });
}

/// The routes sync a frame after `playing` is set: a key pressed in that frame still goes to
/// the slot, and the sync then ends it, so the slot's notes balance and the track hears the
/// next key.
#[test]
fn play_returns_live_keys_to_the_focus_track_when_the_routes_sync_a_frame_late() {
    crate::settings::with_temp_config_home(|| {
        let slot = effect_slot(true);
        let mut app = app();
        let focus = rig(&mut app, &slot);
        open(&mut app, &slot);
        key_down(&app);
        app.playing = true;
        key_down(&app);
        sync(&app);
        assert_eq!(
            slot_events(&slot),
            vec![on(), on(), off()],
            "every note the slot got ends: no hung note"
        );
        assert!(instrument_events(&app, focus).is_empty());
        key_down(&app);
        assert_eq!(instrument_events(&app, focus), vec![on()]);
        assert!(slot_events(&slot).is_empty());
    });
}

#[test]
fn closing_the_window_releases_live_notes() {
    crate::settings::with_temp_config_home(|| {
        let slot = effect_slot(true);
        let mut app = app();
        let focus = rig(&mut app, &slot);
        open(&mut app, &slot);
        key_down(&app);
        app.close_editor();
        sync(&app);
        assert_eq!(slot_events(&slot), vec![on(), off()]);
        key_down(&app);
        assert_eq!(
            instrument_events(&app, focus),
            vec![on()],
            "play is back on the focus track"
        );
    });
}

#[test]
fn opening_another_editor_releases_live_notes() {
    crate::settings::with_temp_config_home(|| {
        let (slot, other) = (effect_slot(true), effect_slot(true));
        let mut app = app();
        let focus = rig(&mut app, &slot);
        let bus = app.add_track(crate::InstrumentKind::Bus);
        app.tracks[bus]
            .track
            .effects
            .edit(|chain| chain.push(other.clone()));
        app.selection = crate::Selection::single(app.tracks[focus].id);
        open(&mut app, &slot);
        key_down(&app);
        open(&mut app, &other);
        assert_eq!(
            slot_events(&slot),
            vec![on(), off()],
            "the first slot's note ended"
        );
        assert!(!slot.show_editor.load(Ordering::Relaxed));
        key_down(&app);
        assert_eq!(
            slot_events(&other),
            vec![on()],
            "the new window has the keys"
        );
        // An instrument's editor is no effect: the keys go back to the focus track.
        app.open_editor(EditorWindow::Instrument(app.tracks[focus].id));
        sync(&app);
        assert_eq!(slot_events(&other), vec![off()]);
        key_down(&app);
        assert_eq!(instrument_events(&app, focus), vec![on()]);
    });
}

#[test]
fn a_midi_effect_window_does_not_take_live_keys() {
    crate::settings::with_temp_config_home(|| {
        let slot = effect_slot(true);
        let mut app = app();
        let focus = rig(&mut app, &slot);
        let midi_slot = effect_slot(true);
        app.tracks[focus]
            .track
            .midi_effects
            .edit(|chain| chain.push(midi_slot.clone()));
        open(&mut app, &midi_slot);
        key_down(&app);
        assert!(slot_events(&midi_slot).is_empty());
        assert_eq!(
            instrument_events(&app, focus),
            vec![on()],
            "auditioning never steals keys"
        );
    });
}

#[test]
fn an_effect_without_a_note_input_does_not_take_live_keys() {
    crate::settings::with_temp_config_home(|| {
        let slot = effect_slot(false);
        let mut app = app();
        let focus = rig(&mut app, &slot);
        assert!(!slot.has_note_port());
        open(&mut app, &slot);
        key_down(&app);
        assert_eq!(instrument_events(&app, focus), vec![on()]);
        assert!(slot_events(&slot).is_empty());
    });
}

#[test]
fn claims_and_record_now_lanes_are_unchanged() {
    use crate::midi::routing::ClaimAction;
    crate::settings::with_temp_config_home(|| {
        let slot = effect_slot(true);
        let mut app = app();
        let focus = rig(&mut app, &slot);
        let claimant = app.add_empty_instrument_track();
        let recording = app.add_empty_instrument_track();
        app.selection = crate::Selection::single(app.tracks[focus].id);
        app.apply_claim_action(ClaimAction {
            track_id: app.tracks[claimant].id,
            device: crate::midi::DeviceId::new("Keys:Keys MIDI 1"),
            on: true,
        });
        open(&mut app, &slot);
        key_down(&app);
        assert_eq!(
            instrument_events(&app, claimant),
            vec![on()],
            "the claim hears its device"
        );
        assert!(
            slot_events(&slot).is_empty(),
            "a claimed device never reaches the effect"
        );
        // The computer keyboard is not claimed: it goes to the effect, and a record-now lane too.
        app.takes.midi_record_now.insert(app.tracks[recording].id);
        sync(&app);
        app.midi.keyboard().note_on(KEY, 100);
        assert_eq!(slot_events(&slot), vec![on()]);
        assert_eq!(
            instrument_events(&app, recording),
            vec![on()],
            "record now still plays"
        );
        assert!(instrument_events(&app, focus).is_empty());
        // The slot's copy is never recorded.
        let routes = app.live_routes();
        assert_eq!(routes.pool[0].source, crate::live_events::LiveSource::NONE);
    });
}

#[test]
fn a_modal_dialog_gates_the_computer_keyboard_but_not_midi_devices() {
    crate::settings::with_temp_config_home(|| {
        let slot = effect_slot(true);
        let mut app = app();
        rig(&mut app, &slot);
        open(&mut app, &slot);
        let ctx = egui::Context::default();
        let key_event = egui::Event::Key {
            key: egui::Key::A,
            physical_key: Some(egui::Key::A),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let raw = |events| egui::RawInput {
            focused: true,
            events,
            ..Default::default()
        };
        let fed = |app: &mut SlimphonicApp, modal: bool, events: Vec<egui::Event>| {
            let _ = crate::headless_frame::run_frame(&ctx, raw(events), |ui| {
                let ctx = ui.ctx().clone();
                if modal {
                    crate::ui::window_placement::note_modal_dialog(&ctx);
                }
                app.feed_main_window_keys(&ctx);
            });
            std::mem::take(&mut app.computer_keys.keyboard_feed.events).len()
        };
        assert_eq!(
            fed(&mut app, true, vec![key_event.clone()]),
            0,
            "a dialog answers the keys"
        );
        // The dialog is noted for this pass and the next: two quiet passes let it go.
        fed(&mut app, false, Vec::new());
        fed(&mut app, false, Vec::new());
        assert_eq!(
            fed(&mut app, false, vec![key_event]),
            1,
            "and without one they play"
        );
        crate::ui::window_placement::note_modal_dialog(&ctx);
        key_down(&app);
        assert_eq!(
            slot_events(&slot),
            vec![on()],
            "a MIDI device plays through a dialog"
        );
    });
}
